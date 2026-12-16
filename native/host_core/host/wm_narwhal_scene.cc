/* Native scene publication (blocker A5): DISPLAY data only, never document geometry.
 *
 * nh_scene_publish_mesh turns a checked request (a preorder tree of mesh and group parts,
 * see host_core.h) into the display mesh of one object. It reproduces, call for call, what
 * the Python display path did through the bmesh and RNA APIs:
 *
 *   mesh part   bmesh.new(); verts.new() per position; faces.new() per polygon, skipping
 *               one that is too short, repeats a vertex or already exists; edges.new() per
 *               loose edge, skipping an existing one; then the program, in order:
 *               ops.recalc_face_normals(faces=all) | face.smooth = True for every face |
 *               ops.remove_doubles(verts=all, dist) | ops.split_edges(edges=<two-face edges
 *               whose calc_face_angle() > angle>) | ops.split_edges(edges=<existing listed
 *               edges, in request order>) | ops.dissolve_limit(angle_limit, verts=all,
 *               edges=all) | loop UVs = picture.uv_of(frame, loop.vert.co)
 *   group part  bmesh.new(), then each child appended as commands._append_bmesh does:
 *               verts.new(matrix @ co) in order, faces.new() with the smooth flag copied,
 *               then the child's face-less edges
 *   publish     bpy.data.meshes.new(name); bm.to_mesh(mesh); bpy.data.objects.new(name,
 *               mesh); <collection>.objects.link(object) -- or, replacing, bm.to_mesh() into
 *               the named object's existing mesh, after bm.transform(transform)
 *
 * with the same user counts, dependency-graph tags and notifiers. Either everything is
 * published or nothing is. The Rust core (nh_scene_mesh_check) refuses a malformed
 * request before any Blender data is touched. */
#include "narwhal_host_core_abi.h"

#include <cstring>
#include <new>

#include "BLI_math_matrix.h"
#include "BLI_string.h"
#include "BLI_string_utf8.h"
#include "BLI_threads.h"
#include "BLI_map.hh"
#include "BLI_vector.hh"
#include <string>

#include "DNA_collection_types.h"
#include "DNA_mesh_types.h"
#include "DNA_object_types.h"
#include "DNA_scene_types.h"

#include "BKE_collection.hh"
#include "BKE_context.hh"
#include "BKE_customdata.hh"
#include "BKE_global.hh"
#include "BKE_idprop.hh"
#include "BKE_layer.hh"
#include "BKE_lib_id.hh"
#include "BKE_main.hh"
#include "BKE_material.hh"
#include "BKE_mesh.h"
#include "BKE_mesh.hh"
#include "BKE_mesh_types.hh"
#include "BKE_object.hh"
#include "BKE_report.hh"
#include "MEM_guardedalloc.h"

#include "DEG_depsgraph.hh"
#include "DEG_depsgraph_build.hh"
#include "DEG_depsgraph_query.hh"

#include "RNA_access.hh"
#include "RNA_path.hh"
#include "RNA_prototypes.hh"

#include "WM_api.hh"
#include "WM_types.hh"

#include "bmesh.hh"

#ifdef WITH_PYTHON
namespace blender {
/* python/intern/bpy_capi_utils.hh: the context `bpy.context` -- and so every Python
 * property assignment -- uses. Declared here: that header is internal to bf_python. */
bContext *BPY_context_get();
}  // namespace blender
#endif

namespace blender {

static_assert(sizeof(NhSceneMeshPart) == 144, "scene mesh part ABI");
static_assert(sizeof(NhSceneMeshRequest) == 64, "scene mesh request ABI");
static_assert(sizeof(NhScenePublishResult) == 24 + 2 * (NH_SCENE_NAME_MAX + 1),
              "scene publish result ABI");
static_assert(NH_SCENE_NAME_MAX + 1 == MAX_ID_NAME - 2, "runtime ID name length");

namespace {

/* `rna_idname_validate`: the name the RNA `new` functions pass to the kernel. */
void validated_name(const char *name, char r_name[MAX_ID_NAME - 2])
{
  BLI_strncpy(r_name, name, MAX_ID_NAME - 2);
  BLI_str_utf8_invalid_strip(r_name, strlen(r_name));
}

/* bmesh.new() */
BMesh *new_bmesh()
{
  BMeshCreateParams params{};
  params.use_toolflags = true;
  BMesh *bm = BM_mesh_create(&bm_mesh_allocsize_default, &params);
  bm->selectmode = SCE_SELECT_VERTEX;
  return bm;
}

/* faces.new(verts), or nullptr where it raises: fewer than three, a repeated vertex, or a
 * face on exactly these vertices already exists. */
BMFace *new_face(BMesh *bm, Span<BMVert *> verts)
{
  if (verts.size() < 3) {
    return nullptr;
  }
  for (int64_t i = 0; i < verts.size(); i++) {
    for (int64_t j = i + 1; j < verts.size(); j++) {
      if (verts[i] == verts[j]) {
        return nullptr;
      }
    }
  }
  if (BM_face_exists(const_cast<BMVert **>(verts.data()), int(verts.size())) != nullptr) {
    return nullptr;
  }
  return BM_face_create_verts(
      bm, const_cast<BMVert **>(verts.data()), int(verts.size()), nullptr, BM_CREATE_NOP, true);
}

/* edges.new((a, b)), skipped where it raises (the edge exists). */
void new_edge(BMesh *bm, BMVert *a, BMVert *b)
{
  if (a != b && BM_edge_exists(a, b) == nullptr) {
    BM_edge_create(bm, a, b, nullptr, BM_CREATE_NOP);
  }
}

void split_edges(BMesh *bm, Vector<BMEdge *> &edges)
{
  if (edges.is_empty()) {
    return; /* the Python path only splits when it found an edge */
  }
  BMOperator op;
  BMO_op_init(bm, &op, BMO_FLAG_DEFAULTS, "split_edges");
  BMO_slot_buffer_from_array(&op,
                             BMO_slot_get(op.slots_in, "edges"),
                             reinterpret_cast<BMHeader **>(edges.data()),
                             int(edges.size()));
  BMO_op_exec(bm, &op);
  BMO_op_finish(bm, &op);
}

/* `_apply_picture_uvs`: `bm.loops.layers.uv.verify()`, then every loop's UV. */
int32_t frame_uvs(BMesh *bm, const double frame[9])
{
  int index = CustomData_get_active_layer(&bm->ldata, CD_PROP_FLOAT2);
  if (index == -1) {
    BM_data_layer_add(bm, &bm->ldata, CD_PROP_FLOAT2);
    index = 0;
  }
  BM_uv_map_attr_pin_ensure_for_all_layers(bm);
  const int offset = CustomData_get_n_offset(&bm->ldata, CD_PROP_FLOAT2, index);
  BMIter faces, loops;
  BMFace *face;
  BMLoop *loop;
  BM_ITER_MESH (face, &faces, bm, BM_FACES_OF_MESH) {
    BM_ITER_ELEM (loop, &loops, face, BM_LOOPS_OF_FACE) {
      const double p[3] = {loop->v->co[0], loop->v->co[1], loop->v->co[2]};
      double uv[2];
      if (nh_scene_frame_uv(frame, p, uv) != NH_OK) {
        return NH_FAILED;
      }
      float *luv = BM_ELEM_CD_GET_FLOAT_P(loop, offset);
      luv[0] = float(uv[0]);
      luv[1] = float(uv[1]);
    }
  }
  return NH_OK;
}

int32_t run_program(BMesh *bm, const NhSceneMeshPart &part, Span<BMVert *> verts)
{
  BMIter iter;
  BMFace *face;
  BMEdge *edge;
  for (uint32_t step = 0; step < part.program_length; step++) {
    switch (part.program[step]) {
      case NH_SCENE_OP_RECALC_NORMALS:
        BMO_op_callf(bm, BMO_FLAG_DEFAULTS, "recalc_face_normals faces=%af");
        break;
      case NH_SCENE_OP_SHADE_SMOOTH:
        BM_ITER_MESH (face, &iter, bm, BM_FACES_OF_MESH) {
          BM_elem_flag_enable(face, BM_ELEM_SMOOTH);
        }
        break;
      case NH_SCENE_OP_WELD:
        BMO_op_callf(
            bm, BMO_FLAG_DEFAULTS, "remove_doubles verts=%av dist=%f", part.weld_distance);
        break;
      case NH_SCENE_OP_SPLIT_SHARP: {
        Vector<BMEdge *> sharp;
        BM_ITER_MESH (edge, &iter, bm, BM_EDGES_OF_MESH) {
          if (BM_edge_face_count(edge) == 2 &&
              double(BM_edge_calc_face_angle_ex(edge, -1.0f)) > part.sharp_angle)
          {
            sharp.append(edge);
          }
        }
        split_edges(bm, sharp);
        break;
      }
      case NH_SCENE_OP_SPLIT_LISTED: {
        Vector<BMEdge *> real;
        for (uint64_t i = 0; i < part.split_edge_count; i++) {
          const uint32_t *pair = part.split_edges + i * 2;
          if (BMEdge *found = BM_edge_exists(verts[pair[0]], verts[pair[1]])) {
            real.append(found);
          }
        }
        split_edges(bm, real);
        break;
      }
      case NH_SCENE_OP_DISSOLVE_FLAT:
        BMO_op_callf(bm,
                     BMO_FLAG_DEFAULTS,
                     "dissolve_limit edges=%ae verts=%av angle_limit=%f",
                     part.dissolve_angle);
        break;
      case NH_SCENE_OP_FRAME_UV:
        if (frame_uvs(bm, part.uv_frame) != NH_OK) {
          return NH_FAILED;
        }
        break;
      default:
        return NH_MALFORMED; /* unreachable after the core's check */
    }
  }
  return NH_OK;
}

BMesh *build_mesh_part(const NhSceneMeshPart &part, int32_t *r_status)
{
  BMesh *bm = new_bmesh();
  Vector<BMVert *> verts(int64_t(part.vertex_count));
  for (uint64_t i = 0; i < part.vertex_count; i++) {
    const double *p = part.positions + i * 3;
    const float co[3] = {float(p[0]), float(p[1]), float(p[2])};
    verts[int64_t(i)] = BM_vert_create(bm, co, nullptr, BM_CREATE_NOP);
  }
  Vector<BMVert *> polygon;
  for (uint64_t f = 0; f < part.face_count; f++) {
    polygon.clear();
    for (uint32_t c = part.face_offsets[f]; c < part.face_offsets[f + 1]; c++) {
      polygon.append(verts[part.face_indices[c]]);
    }
    new_face(bm, polygon);
  }
  for (uint64_t i = 0; i < part.loose_edge_count; i++) {
    const uint32_t *pair = part.loose_edges + i * 2;
    new_edge(bm, verts[pair[0]], verts[pair[1]]);
  }
  const int32_t status = run_program(bm, part, verts);
  if (status != NH_OK) {
    BM_mesh_free(bm);
    *r_status = status;
    return nullptr;
  }
  return bm;
}

/* `matrix @ vertex.co` (mathutils): float products summed in double, per row. */
void apply_matrix(BMesh *bm, const float m[16])
{
  BMIter iter;
  BMVert *v;
  BM_ITER_MESH (v, &iter, bm, BM_VERTS_OF_MESH) {
    const float in[4] = {v->co[0], v->co[1], v->co[2], 1.0f};
    for (int row = 0; row < 3; row++) {
      double dot = 0.0f;
      for (int col = 0; col < 4; col++) {
        dot += double(m[col * 4 + row] * in[col]);
      }
      v->co[row] = float(dot);
    }
  }
}

/* commands._append_bmesh(target, source) */
void append(BMesh *target, BMesh *source)
{
  Vector<BMVert *> map(source->totvert);
  BMIter iter, inner;
  BMVert *v;
  int index = 0;
  BM_ITER_MESH_INDEX (v, &iter, source, BM_VERTS_OF_MESH, index) {
    BM_elem_index_set(v, index); /* set_dirty! */
    map[index] = BM_vert_create(target, v->co, nullptr, BM_CREATE_NOP);
  }
  source->elem_index_dirty &= ~BM_VERT;
  BMFace *face;
  Vector<BMVert *> polygon;
  BM_ITER_MESH (face, &iter, source, BM_FACES_OF_MESH) {
    polygon.clear();
    BM_ITER_ELEM (v, &inner, face, BM_VERTS_OF_FACE) {
      polygon.append(map[BM_elem_index_get(v)]);
    }
    if (BMFace *made = new_face(target, polygon)) {
      BM_elem_flag_set(made, BM_ELEM_SMOOTH, BM_elem_flag_test(face, BM_ELEM_SMOOTH));
    }
  }
  BMEdge *edge;
  BM_ITER_MESH (edge, &iter, source, BM_EDGES_OF_MESH) {
    if (edge->l == nullptr) {
      new_edge(target, map[BM_elem_index_get(edge->v1)], map[BM_elem_index_get(edge->v2)]);
    }
  }
}

/* The BMesh of part `index` and its subtree, or nullptr with *r_status set. */
BMesh *build_node(const NhSceneMeshPart *parts,
                  const uint64_t index,
                  const bool require_vertices,
                  int32_t *r_status)
{
  const NhSceneMeshPart &part = parts[index];
  if ((part.flags & NH_SCENE_PART_GROUP) == 0) {
    return build_mesh_part(part, r_status);
  }
  BMesh *target = new_bmesh();
  const uint64_t end = index + 1 + part.descendants;
  for (uint64_t child = index + 1; child < end; child += 1 + parts[child].descendants) {
    BMesh *source = build_node(parts, child, require_vertices, r_status);
    if (source == nullptr) {
      BM_mesh_free(target);
      return nullptr;
    }
    if (parts[child].matrix != nullptr) {
      apply_matrix(source, parts[child].matrix);
    }
    append(target, source);
    BM_mesh_free(source);
  }
  if (require_vertices && target->totvert == 0) {
    BM_mesh_free(target); /* "block definition ... has no drawable geometry" */
    *r_status = NH_SCENE_EMPTY;
    return nullptr;
  }
  return target;
}

/* bm.to_mesh(mesh) */
void write_mesh(Main *bmain, BMesh *bm, Mesh *mesh)
{
  BMeshToMeshParams to_mesh{};
  to_mesh.update_shapekey_indices = true;
  to_mesh.calc_object_remap = true;
  BM_mesh_bm_to_me(bmain, bm, mesh, &to_mesh);
  DEG_id_tag_update(&mesh->id, ID_RECALC_GEOMETRY_ALL_MODES);
}

void copy_name(char *out, const ID &id)
{
  BLI_strncpy(out, id.name + 2, NH_SCENE_NAME_MAX + 1);
}

void report(NhScenePublishResult *result, const Object &object, const Mesh &mesh)
{
  result->vertices = uint32_t(mesh.verts_num);
  result->edges = uint32_t(mesh.edges_num);
  result->faces = uint32_t(mesh.faces_num);
  result->session_uid = object.id.session_uid;
  copy_name(result->object_name, object.id);
  copy_name(result->mesh_name, mesh.id);
}

int32_t replace(Main *bmain, const NhSceneMeshRequest &request, NhScenePublishResult *result)
{
  Object *object = reinterpret_cast<Object *>(
      BKE_libblock_find_name(bmain, ID_OB, request.name));
  if (object == nullptr || object->type != OB_MESH || object->data == nullptr) {
    return NH_STALE;
  }
  Mesh *mesh = reinterpret_cast<Mesh *>(object->data);
  if (!DEG_is_original(object) || ID_IS_LINKED(&mesh->id) || mesh->runtime->edit_mesh) {
    return NH_FAILED; /* `to_mesh` refuses a mesh in edit mode */
  }
  int32_t status = NH_OK;
  BMesh *bm = build_node(request.parts,
                         0,
                         (request.flags & NH_SCENE_REQUEST_REQUIRE_VERTICES) != 0,
                         &status);
  if (bm == nullptr) {
    return status;
  }
  if (request.transform != nullptr) {
    /* bm.transform(matrix) */
    BMIter iter;
    BMVert *v;
    BM_ITER_MESH (v, &iter, bm, BM_VERTS_OF_MESH) {
      mul_m4_v3(reinterpret_cast<const float(*)[4]>(request.transform), v->co);
    }
  }
  write_mesh(bmain, bm, mesh);
  BM_mesh_free(bm);
  report(result, *object, *mesh);
  return NH_OK;
}

/* bpy.data.objects.new(name, mesh); <collection>.objects.link(object). nullptr (and no
 * object left behind) if the link fails. */
/* `bpy.data.objects.new(name, data)` + `collection.objects.link(object)` */
Object *new_linked_object(Main *bmain, Collection *collection, const char *name, ID *data)
{
  const int type = BKE_object_obdata_to_type(data);
  if (type == -1) {
    return nullptr;
  }
  id_us_plus(data);
  Object *object = BKE_object_add_only_object(bmain, ObjectType(type), name);
  object->data = data;
  BKE_object_materials_sync_length(bmain, object, data);
  WM_main_add_notifier(NC_ID | NA_ADDED, nullptr);

  if (!BKE_collection_object_add(bmain, collection, object)) {
    BKE_id_delete(bmain, object);
    return nullptr;
  }
  DEG_id_tag_update(&collection->id, ID_RECALC_SYNC_TO_EVAL);
  DEG_relations_tag_update(bmain);
  WM_main_add_notifier(NC_OBJECT | ND_DRAW, &object->id);
  return object;
}

Collection *editable_collection(Collection *collection)
{
  if (collection == nullptr || !DEG_is_original(collection) ||
      !BKE_collection_is_content_editable(collection, nullptr))
  {
    return nullptr;
  }
  return collection;
}

/* `mesh = bpy.data.meshes.new(name); bm.to_mesh(mesh); bm.free()` -- no object. */
int32_t create_mesh(Main *bmain, const NhSceneMeshRequest &request, NhScenePublishResult *result)
{
  int32_t status = NH_OK;
  BMesh *bm = build_node(request.parts,
                         0,
                         (request.flags & NH_SCENE_REQUEST_REQUIRE_VERTICES) != 0,
                         &status);
  if (bm == nullptr) {
    return status;
  }
  char name[MAX_ID_NAME - 2];
  validated_name(request.name, name);
  Mesh *mesh = BKE_mesh_add(bmain, name);
  id_us_min(&mesh->id);
  WM_main_add_notifier(NC_ID | NA_ADDED, nullptr);
  write_mesh(bmain, bm, mesh);
  BM_mesh_free(bm);
  result->vertices = uint32_t(mesh->verts_num);
  result->edges = uint32_t(mesh->edges_num);
  result->faces = uint32_t(mesh->faces_num);
  result->session_uid = mesh->id.session_uid;
  copy_name(result->mesh_name, mesh->id);
  return NH_OK;
}

int32_t create(Main *bmain, const NhSceneMeshRequest &request, NhScenePublishResult *result)
{
  Scene *scene = reinterpret_cast<Scene *>(BKE_libblock_find_name(bmain, ID_SCE, request.scene));
  if (scene == nullptr || scene->master_collection == nullptr) {
    return NH_STALE;
  }
  Collection *collection = editable_collection(scene->master_collection);
  if (collection == nullptr) {
    return NH_FAILED;
  }
  int32_t status = NH_OK;
  BMesh *bm = build_node(request.parts,
                         0,
                         (request.flags & NH_SCENE_REQUEST_REQUIRE_VERTICES) != 0,
                         &status);
  if (bm == nullptr) {
    return status;
  }
  if (bm->totface == 0 && request.faceless_collection != nullptr) {
    /* bmesh_to_object: a face-less display object belongs to the app-drawn collection */
    ID *found = BKE_libblock_find_name(bmain, ID_GR, request.faceless_collection);
    if (found == nullptr) {
      BM_mesh_free(bm);
      return NH_SCENE_NEEDS_COLLECTION;
    }
    collection = editable_collection(reinterpret_cast<Collection *>(found));
    if (collection == nullptr) {
      BM_mesh_free(bm);
      return NH_FAILED;
    }
  }
  char name[MAX_ID_NAME - 2];
  validated_name(request.name, name);

  /* bpy.data.meshes.new(name) */
  Mesh *mesh = BKE_mesh_add(bmain, name);
  id_us_min(&mesh->id);
  WM_main_add_notifier(NC_ID | NA_ADDED, nullptr);

  /* bm.to_mesh(mesh); bm.free() */
  write_mesh(bmain, bm, mesh);
  BM_mesh_free(bm);

  Object *object = new_linked_object(bmain, collection, name, &mesh->id);
  if (object == nullptr) {
    BKE_id_delete(bmain, mesh);
    return NH_FAILED;
  }
  report(result, *object, *mesh);
  return NH_OK;
}

}  // namespace
}  // namespace blender

extern "C" int32_t nh_scene_publish_mesh(const NhSceneMeshRequest *request,
                                         NhScenePublishResult *result)
{
  using namespace blender;
  if (result == nullptr) {
    return NH_MALFORMED;
  }
  if (result->version != NH_ABI_VERSION) {
    return NH_VERSION_MISMATCH;
  }
  if (result->size != sizeof(NhScenePublishResult)) {
    return NH_MALFORMED;
  }
  std::memset(reinterpret_cast<char *>(result) + 8, 0, sizeof(NhScenePublishResult) - 8);
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_mesh_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  if (bmain == nullptr) {
    return NH_FAILED;
  }
  try {
    switch (request->mode) {
      case NH_SCENE_MODE_REPLACE:
        return replace(bmain, *request, result);
      case NH_SCENE_MODE_MESH:
        return create_mesh(bmain, *request, result);
      default:
        return create(bmain, *request, result);
    }
  }
  catch (...) {
    /* An allocation failure while building, before any datablock exists. */
    return NH_FAILED;
  }
}

/* ---------------------------------------------------------------------------------------
 * S2: object lifecycle, placement and display state. Each write is the one the Python
 * display code made:
 *
 *   property batch  ob.<bool> / mesh.<bool> / collection.<bool> = v and ob.matrix_world =
 *                   M through the property layer (set, then update with the running
 *                   context when the property has one); id[key] = bool/int/float/str
 *                   through the ID-property API, as `BPy_IDProperty_Map_ValidateAndCreate`
 *   object_new      bpy.data.objects.new(name, <existing mesh>); scene.collection.objects
 *                   .link(object) -- a block instance sharing its definition's mesh
 *   remove          bpy.data.batch_remove(objects), then batch_remove(<their meshes left
 *                   without users>)
 *   app_collection  bridge.curve_collection(): collections.new + children.link when
 *                   missing, layer collections hidden in every view layer, the app-drawn
 *                   flag
 * ------------------------------------------------------------------------------------- */

namespace blender {

static_assert(sizeof(NhSceneProperty) == 64, "scene property ABI");
static_assert(sizeof(NhSceneObjectNew) == 40, "scene object ABI");
static_assert(sizeof(NhSceneMeshClone) == 56, "scene mesh clone ABI");
static_assert(sizeof(NhSceneRemove) == 32, "scene removal ABI");
static_assert(sizeof(NhSceneCollection) == 32, "scene collection ABI");
static_assert(NH_SCENE_IDP_NAME_MAX + 1 == MAX_IDPROP_NAME, "runtime ID-property name length");

namespace {

/* The context Python's attribute assignment updates with (`BPY_context_get`). */
bContext *running_context()
{
#ifdef WITH_PYTHON
  return BPY_context_get();
#else
  return nullptr;
#endif
}

/* `pyrna_py_to_prop`'s tail: update only a property that has an update. */
void update(bContext *C, PointerRNA &ptr, PropertyRNA *prop)
{
  if (RNA_property_update_check(prop)) {
    RNA_property_update(C, &ptr, prop);
  }
}

/* Each setter refuses before it writes; `write` false only checks, so a batch can be
 * refused whole before any of it is applied. */
int32_t set_boolean(
    bContext *C, PointerRNA ptr, const char *name, const bool value, const bool write = true)
{
  PropertyRNA *prop = RNA_struct_find_property(&ptr, name);
  if (prop == nullptr || RNA_property_type(prop) != PROP_BOOLEAN ||
      RNA_property_array_check(prop) || !RNA_property_editable(&ptr, prop))
  {
    return NH_FAILED;
  }
  if (!write) {
    return NH_OK;
  }
  RNA_property_boolean_set(&ptr, prop, value);
  update(C, ptr, prop);
  return NH_OK;
}

int32_t set_matrix(
    bContext *C, PointerRNA ptr, const char *name, const float *values, const bool write)
{
  PropertyRNA *prop = RNA_struct_find_property(&ptr, name);
  if (prop == nullptr || RNA_property_type(prop) != PROP_FLOAT ||
      RNA_property_array_length(&ptr, prop) != 16 || !RNA_property_editable(&ptr, prop))
  {
    return NH_FAILED;
  }
  if (!write) {
    return NH_OK;
  }
  RNA_property_float_set_array(&ptr, prop, values);
  update(C, ptr, prop);
  return NH_OK;
}

/* `BPy_IDProperty_Map_ValidateAndCreate` for one value: assign in place when the existing
 * property has exactly this type, otherwise replace it (keeping its UI data and override
 * flag). A statically typed property of another type is refused, as Python raises. */
int32_t set_id_property(ID *id, const NhSceneProperty &p, const bool write)
{
  PointerRNA ptr = RNA_id_pointer_create(id);
  IDProperty *group = RNA_struct_idprops(&ptr, write);
  if (!write) {
    /* a missing group is created on write; only a statically typed clash refuses */
    IDProperty *exist = group ? IDP_GetPropertyFromGroup(group, p.property) : nullptr;
    const char type = p.kind == NH_SCENE_VALUE_IDP_BOOL   ? IDP_BOOLEAN :
                      p.kind == NH_SCENE_VALUE_IDP_INT    ? IDP_INT :
                      p.kind == NH_SCENE_VALUE_IDP_DOUBLE ? IDP_DOUBLE :
                                                            IDP_STRING;
    const bool same = exist != nullptr && exist->type == type &&
                      (type != IDP_STRING || exist->subtype == IDP_STRING_SUB_UTF8);
    return (exist != nullptr && !same && (exist->flag & IDP_FLAG_STATIC_TYPE) != 0) ?
               NH_FAILED :
               NH_OK;
  }
  if (group == nullptr) {
    return NH_FAILED;
  }
  const char *key = p.property;
  IDProperty *exist = IDP_GetPropertyFromGroup(group, key);
  const char type = p.kind == NH_SCENE_VALUE_IDP_BOOL   ? IDP_BOOLEAN :
                    p.kind == NH_SCENE_VALUE_IDP_INT    ? IDP_INT :
                    p.kind == NH_SCENE_VALUE_IDP_DOUBLE ? IDP_DOUBLE :
                                                          IDP_STRING;
  if (exist != nullptr && exist->type == type &&
      (type != IDP_STRING || exist->subtype == IDP_STRING_SUB_UTF8))
  {
    switch (type) {
      case IDP_BOOLEAN:
        IDP_bool_set(exist, p.flag != 0);
        break;
      case IDP_INT:
        IDP_int_set(exist, int(p.number));
        break;
      case IDP_DOUBLE:
        IDP_double_set(exist, p.number);
        break;
      default:
        IDP_AssignStringMaxSize(exist, p.text, int(strlen(p.text)) + 1);
        break;
    }
    return NH_OK;
  }
  if (exist != nullptr && (exist->flag & IDP_FLAG_STATIC_TYPE) != 0) {
    return NH_FAILED;
  }
  IDProperty *made = nullptr;
  switch (type) {
    case IDP_BOOLEAN:
      made = bke::idprop::create_bool(key, p.flag != 0).release();
      break;
    case IDP_INT:
      made = bke::idprop::create(key, int(p.number)).release();
      break;
    case IDP_DOUBLE:
      made = bke::idprop::create(key, p.number).release();
      break;
    default: {
      IDPropertyTemplate val = {0};
      val.string.str = p.text;
      val.string.len = int(strlen(p.text)) + 1;
      val.string.subtype = IDP_STRING_SUB_UTF8;
      made = IDP_New(IDP_STRING, &val, key);
      break;
    }
  }
  if (exist != nullptr) {
    if (exist->ui_data) {
      const eIDPropertyUIDataType src_type = IDP_ui_data_type(exist);
      IDPropertyUIData *ui_data = exist->ui_data;
      exist->ui_data = nullptr;
      made->ui_data = IDP_TryConvertUIData(ui_data, src_type, IDP_ui_data_type(made));
    }
    made->flag |= (exist->flag & IDP_FLAG_OVERRIDABLE_LIBRARY);
  }
  IDP_ReplaceInGroup_ex(group, made, exist, 0);
  return NH_OK;
}

/* `BKE_libblock_find_name` (the first LOCAL ID of a type with a name) for a whole batch:
 * one pass over each ID list instead of one per entry, which made a 5,702-object
 * visibility batch quadratic. */
class OwnerIndex {
 public:
  ID *find(Main *bmain, const short code, const char *name)
  {
    Map<std::string, ID *> &index = indices_.lookup_or_add_cb(code, [&]() {
      Map<std::string, ID *> made;
      ListBase *list = which_libbase(bmain, code);
      for (ID *id = list ? static_cast<ID *>(list->first) : nullptr; id;
           id = static_cast<ID *>(id->next))
      {
        if (id->lib == nullptr) {
          made.add(id->name + 2, id); /* keeps the first, as the linear search finds */
        }
      }
      return made;
    });
    return index.lookup_default(name, nullptr);
  }

 private:
  Map<short, Map<std::string, ID *>> indices_;
};

ID *find_owner(Main *bmain, const NhSceneProperty &p, OwnerIndex &index)
{
  const short code = p.owner_type == NH_SCENE_OWNER_OBJECT ? ID_OB :
                     p.owner_type == NH_SCENE_OWNER_MESH   ? ID_ME :
                                                             ID_GR;
  return index.find(bmain, code, p.owner);
}

}  // namespace
}  // namespace blender

extern "C" int32_t nh_scene_set_properties(const NhSceneProperty *properties,
                                           const uint64_t count)
{
  using namespace blender;
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_property_check(properties, count);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  bContext *C = running_context();
  if (bmain == nullptr || C == nullptr) {
    return NH_FAILED;
  }
  /* Pass 0 resolves and checks every entry, pass 1 writes: a stale owner or a refused
   * property anywhere in the batch leaves the scene untouched. */
  OwnerIndex index; /* the writes below create, rename and delete no ID */
  for (const bool write : {false, true}) {
    for (uint64_t i = 0; i < count; i++) {
      const NhSceneProperty &p = properties[i];
      ID *id = find_owner(bmain, p, index);
      if (id == nullptr) {
        return NH_STALE;
      }
      int32_t status = NH_OK;
      switch (p.kind) {
        case NH_SCENE_VALUE_BOOL:
          status = set_boolean(C, RNA_id_pointer_create(id), p.property, p.flag != 0, write);
          break;
        case NH_SCENE_VALUE_MATRIX:
          status = set_matrix(C, RNA_id_pointer_create(id), p.property, p.matrix, write);
          break;
        default:
          status = set_id_property(id, p, write);
          break;
      }
      if (status != NH_OK) {
        return status;
      }
    }
  }
  return NH_OK;
}

extern "C" int32_t nh_scene_object_new(const NhSceneObjectNew *request,
                                       NhScenePublishResult *result)
{
  using namespace blender;
  if (result == nullptr || result->size != sizeof(NhScenePublishResult)) {
    return NH_MALFORMED;
  }
  if (result->version != NH_ABI_VERSION) {
    return NH_VERSION_MISMATCH;
  }
  std::memset(reinterpret_cast<char *>(result) + 8, 0, sizeof(NhScenePublishResult) - 8);
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_object_new_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  if (bmain == nullptr) {
    return NH_FAILED;
  }
  Scene *scene = reinterpret_cast<Scene *>(BKE_libblock_find_name(bmain, ID_SCE, request->scene));
  const short code = request->data_code == 0 ? short(ID_ME) : short(request->data_code);
  ID *mesh = BKE_libblock_find_name(bmain, code, request->mesh);
  if (scene == nullptr || scene->master_collection == nullptr || mesh == nullptr) {
    return NH_STALE;
  }
  Collection *collection = editable_collection(scene->master_collection);
  if (collection == nullptr) {
    return NH_FAILED;
  }
  char name[MAX_ID_NAME - 2];
  validated_name(request->name, name);
  Object *object = new_linked_object(bmain, collection, name, mesh);
  if (object == nullptr) {
    return NH_FAILED;
  }
  if (code == ID_ME) {
    report(result, *object, *reinterpret_cast<Mesh *>(mesh));
  }
  else {
    result->session_uid = object->id.session_uid;
    copy_name(result->object_name, object->id);
    copy_name(result->mesh_name, *mesh);
  }
  return NH_OK;
}

extern "C" int32_t nh_scene_mesh_clone(const NhSceneMeshClone *request,
                                       NhScenePublishResult *result)
{
  using namespace blender;
  if (result == nullptr || result->size != sizeof(NhScenePublishResult)) {
    return NH_MALFORMED;
  }
  if (result->version != NH_ABI_VERSION) {
    return NH_VERSION_MISMATCH;
  }
  std::memset(reinterpret_cast<char *>(result) + 8, 0, sizeof(NhScenePublishResult) - 8);
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_mesh_clone_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  if (bmain == nullptr) {
    return NH_FAILED;
  }
  Scene *scene = reinterpret_cast<Scene *>(BKE_libblock_find_name(bmain, ID_SCE, request->scene));
  Object *source_object = reinterpret_cast<Object *>(
      BKE_libblock_find_name(bmain, ID_OB, request->source_object));
  if (scene == nullptr || scene->master_collection == nullptr || source_object == nullptr) {
    return NH_STALE;
  }
  if (source_object->type != OB_MESH || source_object->data == nullptr) {
    return NH_FAILED;
  }
  Mesh *source_mesh = reinterpret_cast<Mesh *>(source_object->data);
  if (!DEG_is_original(source_object) || ID_IS_LINKED(&source_mesh->id) ||
      source_mesh->runtime->edit_mesh)
  {
    return NH_FAILED;
  }
  Collection *collection = editable_collection(scene->master_collection);
  if (collection == nullptr) {
    return NH_FAILED;
  }
  if (source_mesh->faces_num == 0 && request->faceless_collection != nullptr) {
    ID *found = BKE_libblock_find_name(bmain, ID_GR, request->faceless_collection);
    if (found == nullptr) {
      return NH_SCENE_NEEDS_COLLECTION;
    }
    collection = editable_collection(reinterpret_cast<Collection *>(found));
    if (collection == nullptr) {
      return NH_FAILED;
    }
  }
  Mesh *mesh = nullptr;
  try {
    ID *copied_id = BKE_id_copy(bmain, &source_mesh->id);
    if (copied_id == nullptr) {
      return NH_FAILED;
    }
    mesh = reinterpret_cast<Mesh *>(copied_id);
    id_us_min(&mesh->id);

    char name[MAX_ID_NAME - 2];
    validated_name(request->name, name);
    PointerRNA mesh_ptr = RNA_id_pointer_create(&mesh->id);
    PropertyRNA *name_prop = RNA_struct_find_property(&mesh_ptr, "name");
    if (name_prop != nullptr && RNA_property_type(name_prop) == PROP_STRING &&
        RNA_property_editable(&mesh_ptr, name_prop))
    {
      RNA_property_string_set(&mesh_ptr, name_prop, name);
    }

    if (request->transform != nullptr) {
      MutableSpan<float3> positions = mesh->vert_positions_for_write();
      const float *m = request->transform;
      /* A pure translation leaves the cached normals valid. */
      if (m[0] == 1.0f && m[1] == 0.0f && m[2] == 0.0f && m[4] == 0.0f && m[5] == 1.0f &&
          m[6] == 0.0f && m[8] == 0.0f && m[9] == 0.0f && m[10] == 1.0f)
      {
        const float3 delta(m[12], m[13], m[14]);
        if (delta.x != 0.0f || delta.y != 0.0f || delta.z != 0.0f) {
          for (float3 &co : positions) {
            co += delta;
          }
          mesh->tag_positions_changed_uniformly();
        }
      }
      else {
        const float (*mat)[4] = reinterpret_cast<const float (*)[4]>(m);
        for (float3 &co : positions) {
          mul_m4_v3(mat, co);
        }
        mesh->tag_positions_changed();
      }
    }
    DEG_id_tag_update(&mesh->id, ID_RECALC_GEOMETRY_ALL_MODES);
    WM_main_add_notifier(NC_ID | NA_ADDED, nullptr);

    Object *object = new_linked_object(bmain, collection, name, &mesh->id);
    if (object == nullptr) {
      BKE_id_delete(bmain, mesh);
      return NH_FAILED;
    }
    report(result, *object, *mesh);
    return NH_OK;
  }
  catch (...) {
    if (mesh != nullptr) {
      BKE_id_delete(bmain, mesh);
    }
    return NH_FAILED;
  }
}

extern "C" int32_t nh_scene_remove(const NhSceneRemove *request, uint64_t *removed)
{
  using namespace blender;
  if (removed == nullptr) {
    return NH_MALFORMED;
  }
  *removed = 0;
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_remove_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  if (bmain == nullptr) {
    return NH_FAILED;
  }
  if (request->flags == NH_SCENE_REMOVE_UNUSED_MESHES) {
    /* `if mesh.users == 0: bpy.data.meshes.remove(mesh)` for each allocated mesh */
    Vector<ID *> meshes;
    for (uint64_t i = 0; i < request->count; i++) {
      ID *id = BKE_libblock_find_name(bmain, ID_ME, request->objects[i]);
      if (id == nullptr) {
        return NH_STALE;
      }
      meshes.append_non_duplicates(id);
    }
    Set<ID *> unused;
    for (ID *id : meshes) {
      if (id->us == 0) {
        unused.add(id);
      }
    }
    if (!unused.is_empty()) {
      BKE_id_multi_delete(bmain, unused);
      WM_main_add_notifier(NC_WINDOW, nullptr);
    }
    *removed = uint64_t(unused.size());
    return NH_OK;
  }
  const bool mesh_only = (request->flags & NH_SCENE_REMOVE_ORPHANS_MESH_ONLY) != 0;
  Set<ID *> objects;
  Vector<ID *> data;
  for (uint64_t i = 0; i < request->count; i++) {
    ID *id = BKE_libblock_find_name(bmain, ID_OB, request->objects[i]);
    if (id == nullptr) {
      return NH_STALE; /* nothing deleted yet */
    }
    objects.add(id);
    Object *object = reinterpret_cast<Object *>(id);
    if (object->data != nullptr) {
      data.append_non_duplicates(static_cast<ID *>(object->data));
    }
  }
  if (objects.is_empty()) {
    return NH_OK;
  }
  /* bpy.data.batch_remove(objects) */
  BKE_id_multi_delete(bmain, objects);
  WM_main_add_notifier(NC_WINDOW, nullptr);
  *removed = uint64_t(objects.size());
  if ((request->flags & NH_SCENE_REMOVE_ORPHAN_MESHES) != 0) {
    Set<ID *> orphans;
    for (ID *id : data) {
      /* `meshes.remove(data)` refuses (TypeError) any other kind of data */
      if (id->us == 0 && (!mesh_only || GS(id->name) == ID_ME)) {
        orphans.add(id);
      }
    }
    if (!orphans.is_empty()) {
      BKE_id_multi_delete(bmain, orphans);
      WM_main_add_notifier(NC_WINDOW, nullptr);
    }
  }
  return NH_OK;
}

extern "C" int32_t nh_scene_app_collection(const NhSceneCollection *request)
{
  using namespace blender;
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_collection_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  bContext *C = running_context();
  if (bmain == nullptr || C == nullptr) {
    return NH_FAILED;
  }
  Scene *scene = reinterpret_cast<Scene *>(BKE_libblock_find_name(bmain, ID_SCE, request->scene));
  if (scene == nullptr || scene->master_collection == nullptr) {
    return NH_STALE;
  }
  Collection *collection = reinterpret_cast<Collection *>(
      BKE_libblock_find_name(bmain, ID_GR, request->name));
  if (collection == nullptr) {
    /* bpy.data.collections.new(name) */
    char name[MAX_ID_NAME - 2];
    validated_name(request->name, name);
    collection = BKE_collection_add(bmain, nullptr, name);
    WM_main_add_notifier(NC_ID | NA_ADDED, nullptr);
  }
  Collection *master = scene->master_collection;
  if (BKE_collection_child_find(master, collection) == nullptr) {
    /* scene.collection.children.link(collection) */
    if (!DEG_is_original(master) || !DEG_is_original(collection) ||
        !BKE_collection_is_content_editable(master, nullptr) ||
        !BKE_collection_child_add(bmain, master, collection))
    {
      return NH_FAILED;
    }
    DEG_id_tag_update(&master->id, ID_RECALC_SYNC_TO_EVAL);
    DEG_relations_tag_update(bmain);
    WM_main_add_notifier(NC_OBJECT | ND_DRAW, &collection->id);
  }
  for (ViewLayer &view_layer : scene->view_layers) {
    /* `vl.layer_collection.children` resyncs a view layer tagged by the link above */
    BKE_view_layer_synced_ensure(*bmain, scene, &view_layer);
    LayerCollection *top = static_cast<LayerCollection *>(view_layer.layer_collections.first);
    if (top == nullptr) {
      continue;
    }
    for (LayerCollection &layer : top->layer_collections) {
      if (layer.collection == collection && (layer.flag & LAYER_COLLECTION_HIDE) == 0) {
        /* lc.hide_viewport = True */
        PointerRNA ptr = RNA_pointer_create_discrete(&scene->id, RNA_LayerCollection, &layer);
        if (set_boolean(C, ptr, "hide_viewport", true) != NH_OK) {
          return NH_FAILED;
        }
      }
    }
  }
  if ((request->flags & NH_SCENE_COLLECTION_APP_DRAWN) != 0 &&
      (collection->flag & COLLECTION_APP_DRAWN) == 0)
  {
    /* coll.narwhal_app_drawn = True */
    if (set_boolean(C, RNA_id_pointer_create(&collection->id), "narwhal_app_drawn", true) !=
        NH_OK)
    {
      return NH_FAILED;
    }
  }
  return NH_OK;
}

/* ---------------------------------------------------------------------------------------
 * S3: display materials, made through the runtime's own RNA functions exactly as the
 * Python display code called them (`pyrna_func_call`: parameters by identifier, the
 * running context, reports turned into a refusal), so node defaults, sockets and links
 * are the runtime's, not a copy of them.
 * ------------------------------------------------------------------------------------- */

namespace blender {

static_assert(sizeof(NhSceneMaterial) == 72, "scene material ABI");

namespace {

/* One RNA function call with its parameter list. */
class RnaCall {
 public:
  RnaCall(const PointerRNA &self, const char *name) : self_(self)
  {
    func_ = RNA_struct_find_function(self_.type, name);
    if (func_ != nullptr) {
      RNA_parameter_list_create(&parms_, &self_, func_);
      live_ = true;
    }
  }
  ~RnaCall()
  {
    if (live_) {
      RNA_parameter_list_free(&parms_);
    }
  }
  RnaCall(const RnaCall &) = delete;
  RnaCall &operator=(const RnaCall &) = delete;

  bool string(const char *id, const char *value)
  {
    PropertyRNA *parm;
    void *data = slot(id, &parm);
    if (data != nullptr && RNA_property_type(parm) == PROP_ENUM) {
      /* an enum parameter by identifier, as `pyrna_py_to_prop` converts it */
      int found;
      if (!RNA_property_enum_value(running_context(), &self_, parm, value, &found)) {
        return false;
      }
      *static_cast<int *>(data) = found;
      return true;
    }
    if (data == nullptr || RNA_property_type(parm) != PROP_STRING) {
      return false;
    }
    if (RNA_property_flag(parm) & PROP_THICK_WRAP) {
      BLI_strncpy(static_cast<char *>(data), value, RNA_property_string_maxlength(parm));
    }
    else {
      *static_cast<const char **>(data) = value;
    }
    return true;
  }
  bool boolean(const char *id, const bool value)
  {
    PropertyRNA *parm;
    void *data = slot(id, &parm);
    if (data == nullptr || RNA_property_type(parm) != PROP_BOOLEAN) {
      return false;
    }
    *static_cast<bool *>(data) = value;
    return true;
  }
  bool integer(const char *id, const int value)
  {
    PropertyRNA *parm;
    void *data = slot(id, &parm);
    if (data == nullptr || RNA_property_type(parm) != PROP_INT) {
      return false;
    }
    *static_cast<int *>(data) = value;
    return true;
  }
  /* `value` must outlive the call (a non-thick RNA pointer parameter keeps its address). */
  bool pointer(const char *id, PointerRNA &value)
  {
    PropertyRNA *parm;
    void *data = slot(id, &parm);
    if (data == nullptr || RNA_property_type(parm) != PROP_POINTER) {
      return false;
    }
    if (RNA_parameter_flag(parm) & PARM_RNAPTR) {
      if (RNA_property_flag(parm) & PROP_THICK_WRAP) {
        *static_cast<PointerRNA *>(data) = value;
      }
      else {
        *static_cast<PointerRNA **>(data) = &value;
      }
    }
    else {
      *static_cast<void **>(data) = value.data;
    }
    return true;
  }
  /* False when the function is missing or reported an error (Python raised). */
  bool call(bContext *C)
  {
    if (!live_) {
      return false;
    }
    ReportList reports;
    BKE_reports_init(&reports, RPT_STORE | RPT_PRINT_HANDLED_BY_OWNER);
    RNA_function_call(C, &reports, &self_, func_, &parms_);
    const bool failed = BKE_reports_contain(&reports, RPT_ERROR);
    BKE_reports_free(&reports);
    return !failed;
  }
  /* The returned pointer, as `pyrna_param_to_py` wraps it. */
  PointerRNA result(const char *id)
  {
    PropertyRNA *parm;
    void *data = slot(id, &parm);
    if (data == nullptr || RNA_property_type(parm) != PROP_POINTER) {
      return PointerRNA_NULL;
    }
    StructRNA *type = RNA_property_pointer_type(&self_, parm);
    if (RNA_parameter_flag(parm) & PARM_RNAPTR) {
      return (RNA_property_flag(parm) & PROP_THICK_WRAP) ?
                 *static_cast<PointerRNA *>(data) :
                 **static_cast<PointerRNA **>(data);
    }
    void *value = *static_cast<void **>(data);
    if (value == nullptr) {
      return PointerRNA_NULL;
    }
    return RNA_struct_is_ID(type) ? RNA_id_pointer_create(static_cast<ID *>(value)) :
                                    RNA_pointer_create_discrete(self_.owner_id, type, value);
  }

 private:
  void *slot(const char *id, PropertyRNA **r_parm)
  {
    if (!live_) {
      return nullptr;
    }
    PropertyRNA *parm = RNA_function_find_parameter(&self_, func_, id);
    if (parm == nullptr) {
      return nullptr;
    }
    *r_parm = parm;
    void *data = nullptr;
    RNA_parameter_get(&parms_, parm, &data);
    return data;
  }

  PointerRNA self_;
  FunctionRNA *func_ = nullptr;
  ParameterList parms_;
  bool live_ = false;
};

/* `owner.<collection>` as Python sees it for a method call (`collection_type_get`). */
bool collection_self(PointerRNA owner, const char *name, PointerRNA *r_self)
{
  PropertyRNA *prop = RNA_struct_find_property(&owner, name);
  return prop != nullptr && RNA_property_type(prop) == PROP_COLLECTION &&
         RNA_property_collection_type_get(&owner, prop, r_self);
}

/* `owner.<collection>[key]` / `.get(key)`; NULL pointer when absent. */
PointerRNA lookup(PointerRNA owner, const char *collection, const char *key)
{
  PointerRNA found = PointerRNA_NULL;
  PropertyRNA *prop = RNA_struct_find_property(&owner, collection);
  if (prop == nullptr || RNA_property_type(prop) != PROP_COLLECTION ||
      !RNA_property_collection_lookup_string(&owner, prop, key, &found))
  {
    return PointerRNA_NULL;
  }
  return found;
}

/* `bpy.data.materials.new(name)` */
PointerRNA new_material(bContext *C, Main *bmain, const char *name)
{
  PointerRNA self;
  if (!collection_self(RNA_main_pointer_create(bmain), "materials", &self)) {
    return PointerRNA_NULL;
  }
  RnaCall call(self, "new");
  if (!call.string("name", name) || !call.call(C)) {
    return PointerRNA_NULL;
  }
  return call.result("material");
}

/* `socket.default_value = (r, g, b, a)` */
bool set_color(bContext *C, PointerRNA socket, const double color[4])
{
  PropertyRNA *prop = RNA_struct_find_property(&socket, "default_value");
  if (prop == nullptr || RNA_property_type(prop) != PROP_FLOAT ||
      RNA_property_array_length(&socket, prop) != 4 || !RNA_property_editable(&socket, prop))
  {
    return false;
  }
  const float values[4] = {float(color[0]), float(color[1]), float(color[2]), float(color[3])};
  RNA_property_float_set_array(&socket, prop, values);
  update(C, socket, prop);
  return true;
}

/* `links.new(output_socket, input_socket)` */
bool new_link(bContext *C, PointerRNA tree, PointerRNA from, PointerRNA to)
{
  PointerRNA self;
  if (from.data == nullptr || to.data == nullptr || !collection_self(tree, "links", &self)) {
    return false;
  }
  RnaCall call(self, "new");
  return call.pointer("input", from) && call.pointer("output", to) && call.call(C);
}

/* `_apply_layer_material` / `_picture_display_material`: the material, created when no
 * material has this exact name. */
int32_t display_material(bContext *C,
                         Main *bmain,
                         const NhSceneMaterial &request,
                         PointerRNA *r_material,
                         uint32_t *r_flags)
{
  if (ID *found = BKE_libblock_find_name(bmain, ID_MA, request.material)) {
    *r_material = RNA_id_pointer_create(found);
    return NH_OK;
  }
  PointerRNA material = new_material(C, bmain, request.material);
  if (material.data == nullptr) {
    return NH_FAILED;
  }
  *r_material = material;
  /* mat.use_nodes = True */
  if (set_boolean(C, material, "use_nodes", true) != NH_OK) {
    return NH_FAILED;
  }
  PointerRNA tree = RNA_pointer_get(&material, "node_tree");
  if (tree.data == nullptr) {
    return NH_FAILED;
  }
  PointerRNA bsdf = lookup(tree, "nodes", "Principled BSDF");
  if (request.kind == NH_SCENE_MATERIAL_LAYER) {
    if (bsdf.data != nullptr &&
        !set_color(C, lookup(bsdf, "inputs", "Base Color"), request.color))
    {
      return NH_FAILED;
    }
    return NH_OK;
  }
  /* tex = nodes.new("ShaderNodeTexImage") */
  PointerRNA nodes;
  if (!collection_self(tree, "nodes", &nodes)) {
    return NH_FAILED;
  }
  PointerRNA tex;
  {
    RnaCall call(nodes, "new");
    if (!call.string("type", "ShaderNodeTexImage") || !call.call(C)) {
      return NH_FAILED;
    }
    tex = call.result("node");
  }
  if (tex.data == nullptr) {
    return NH_FAILED;
  }
  /* tex.image = bpy.data.images.load(path, check_existing=True); RuntimeError -> logged */
  PointerRNA images;
  if (!collection_self(RNA_main_pointer_create(bmain), "images", &images)) {
    return NH_FAILED;
  }
  RnaCall load(images, "load");
  if (!load.string("filepath", request.image) || !load.boolean("check_existing", true)) {
    return NH_FAILED;
  }
  if (load.call(C)) {
    PointerRNA image = load.result("image");
    PropertyRNA *prop = RNA_struct_find_property(&tex, "image");
    if (prop == nullptr || RNA_property_type(prop) != PROP_POINTER ||
        !RNA_property_editable(&tex, prop))
    {
      return NH_FAILED;
    }
    RNA_property_pointer_set(&tex, prop, image, nullptr);
    update(C, tex, prop);
  }
  else {
    *r_flags |= NH_SCENE_MATERIAL_IMAGE_UNREADABLE;
  }
  if (bsdf.data != nullptr) {
    if (!new_link(C, tree, lookup(tex, "outputs", "Color"), lookup(bsdf, "inputs", "Base Color")) ||
        !new_link(C, tree, lookup(tex, "outputs", "Alpha"), lookup(bsdf, "inputs", "Alpha")))
    {
      return NH_FAILED;
    }
  }
  return NH_OK;
}

}  // namespace
}  // namespace blender

extern "C" int32_t nh_scene_append_material(const NhSceneMaterial *request, uint32_t *flags)
{
  using namespace blender;
  if (flags == nullptr) {
    return NH_MALFORMED;
  }
  *flags = 0;
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_material_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  bContext *C = running_context();
  if (bmain == nullptr || C == nullptr) {
    return NH_FAILED;
  }
  const bool to_curve = request->kind == NH_SCENE_MATERIAL_APPEND_TO_CURVE;
  ID *mesh = BKE_libblock_find_name(bmain, to_curve ? ID_CU_LEGACY : ID_ME, request->mesh);
  if (mesh == nullptr) {
    return NH_STALE; /* before any material is made */
  }
  PointerRNA material = PointerRNA_NULL;
  if (request->kind >= NH_SCENE_MATERIAL_APPEND_TO_MESH) {
    ID *found = BKE_libblock_find_name(bmain, ID_MA, request->material);
    if (found == nullptr) {
      return NH_STALE;
    }
    material = RNA_id_pointer_create(found);
  }
  else {
    const int32_t made = display_material(C, bmain, *request, &material, flags);
    if (made != NH_OK) {
      return made;
    }
  }
  /* mesh.materials.append(material) */
  PointerRNA slots;
  if (!collection_self(RNA_id_pointer_create(mesh), "materials", &slots)) {
    return NH_FAILED;
  }
  RnaCall append(slots, "append");
  if (!append.pointer("material", material) || !append.call(C)) {
    return NH_FAILED;
  }
  return NH_OK;
}

/* ---------------------------------------------------------------------------------------
 * S4: selection writes. The selection plan (which names change) is the caller's; this
 * makes the writes: `ob.select_set(state)` through the runtime's RNA function, and the
 * active object through `view_layer.objects.active`, each refusal skipped as the Python
 * `try/except` did.
 * ------------------------------------------------------------------------------------- */

namespace blender {

static_assert(sizeof(NhSceneSelect) == 56, "scene selection ABI");

namespace {

uint64_t select_each(bContext *C,
                     Main *bmain,
                     const char *const *names,
                     const uint64_t count,
                     const bool state)
{
  uint64_t applied = 0;
  for (uint64_t i = 0; i < count; i++) {
    ID *id = BKE_libblock_find_name(bmain, ID_OB, names[i]);
    if (id == nullptr) {
      continue; /* `by_name.get(name)` found nothing */
    }
    RnaCall call(RNA_id_pointer_create(id), "select_set");
    if (call.boolean("state", state) && call.call(C)) {
      applied++;
    }
  }
  return applied;
}

}  // namespace
}  // namespace blender

extern "C" int32_t nh_scene_select(const NhSceneSelect *request, uint64_t *applied)
{
  using namespace blender;
  if (applied == nullptr) {
    return NH_MALFORMED;
  }
  *applied = 0;
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_select_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  bContext *C = running_context();
  if (bmain == nullptr || C == nullptr) {
    return NH_FAILED;
  }
  *applied = select_each(C, bmain, request->deselect, request->deselect_count, false) +
             select_each(C, bmain, request->select, request->select_count, true);
  if ((request->flags & NH_SCENE_SELECT_SET_ACTIVE) == 0) {
    return NH_OK;
  }
  /* bpy.context.view_layer.objects.active = <object or None> */
  Scene *scene = CTX_data_scene(C);
  ViewLayer *view_layer = CTX_data_view_layer(C);
  if (scene == nullptr || view_layer == nullptr) {
    return NH_FAILED;
  }
  PointerRNA objects;
  PointerRNA layer = RNA_pointer_create_discrete(&scene->id, RNA_ViewLayer, view_layer);
  if (!collection_self(layer, "objects", &objects)) {
    return NH_FAILED;
  }
  PropertyRNA *prop = RNA_struct_find_property(&objects, "active");
  if (prop == nullptr || RNA_property_type(prop) != PROP_POINTER) {
    return NH_FAILED;
  }
  PointerRNA active = PointerRNA_NULL;
  if (request->active != nullptr) {
    ID *id = BKE_libblock_find_name(bmain, ID_OB, request->active);
    if (id == nullptr) {
      return NH_OK; /* the Python caller only assigns an object it found */
    }
    active = RNA_id_pointer_create(id);
  }
  ReportList reports;
  BKE_reports_init(&reports, RPT_STORE | RPT_PRINT_HANDLED_BY_OWNER);
  RNA_property_pointer_set(&objects, prop, active, &reports);
  const bool refused = BKE_reports_contain(&reports, RPT_ERROR);
  BKE_reports_free(&reports);
  if (!refused) {
    update(C, objects, prop);
  }
  return NH_OK;
}

/* ---------------------------------------------------------------------------------------
 * S6: the library thumbnail scene, through the runtime's own layers: `bpy.data`
 * collection functions for datablocks, the RNA path layer for property writes, the
 * spline functions for wires, and the render operator as `bpy.ops` calls it.
 * ------------------------------------------------------------------------------------- */

namespace blender {

static_assert(sizeof(NhSceneRna) == 56, "scene RNA write ABI");
static_assert(sizeof(NhSceneDataNew) == 32, "scene data ABI");
static_assert(sizeof(NhSceneDataRemove) == 40, "scene data removal ABI");
static_assert(sizeof(NhScenePolylines) == 40, "scene polyline ABI");
static_assert(sizeof(NhSceneRender) == 24, "scene render ABI");
static_assert(NH_SCENE_ID_CU == uint32_t(ID_CU_LEGACY) && NH_SCENE_ID_SCE == uint32_t(ID_SCE),
              "runtime ID codes");

namespace {

struct DataCollection {
  short code;
  const char *collection;
  const char *parameter;
};

constexpr DataCollection DATA_COLLECTIONS[] = {
    {ID_OB, "objects", "object"},
    {ID_ME, "meshes", "mesh"},
    {ID_CU_LEGACY, "curves", "curve"},
    {ID_CA, "cameras", "camera"},
    {ID_MA, "materials", "material"},
    {ID_WO, "worlds", "world"},
    {ID_SCE, "scenes", "scene"},
};

const DataCollection *data_collection(const uint32_t code)
{
  for (const DataCollection &c : DATA_COLLECTIONS) {
    if (uint32_t(c.code) == code) {
      return &c;
    }
  }
  return nullptr;
}

/* `owner.<path> = value`, as `pyrna_py_to_prop` assigns it; `write` false only checks. */
int32_t set_rna(bContext *C, Main *bmain, const NhSceneRna &e, const bool write)
{
  ID *owner = BKE_libblock_find_name(bmain, short(e.owner_code), e.owner);
  if (owner == nullptr) {
    return NH_STALE;
  }
  PointerRNA id_ptr = RNA_id_pointer_create(owner);
  PointerRNA ptr;
  PropertyRNA *prop;
  if (!RNA_path_resolve_property(&id_ptr, e.path, &ptr, &prop) ||
      !RNA_property_editable(&ptr, prop))
  {
    return NH_FAILED;
  }
  const PropertyType type = RNA_property_type(prop);
  const int length = RNA_property_array_check(prop) ? RNA_property_array_length(&ptr, prop) : 0;
  const bool shaped = length == 0 ? e.value_count == 1 : int(e.value_count) == length;
  switch (e.kind) {
    case NH_SCENE_RNA_BOOL:
      if (type != PROP_BOOLEAN || !shaped || length != 0) {
        return NH_FAILED;
      }
      if (write) {
        RNA_property_boolean_set(&ptr, prop, e.values[0] != 0.0);
      }
      break;
    case NH_SCENE_RNA_INT:
      if (type != PROP_INT || !shaped || length != 0) {
        return NH_FAILED;
      }
      if (write) {
        RNA_property_int_set(&ptr, prop, int(e.values[0]));
      }
      break;
    case NH_SCENE_RNA_FLOAT: {
      if (type != PROP_FLOAT || !shaped || length > 16) {
        return NH_FAILED;
      }
      if (write) {
        if (length == 0) {
          RNA_property_float_set(&ptr, prop, float(e.values[0]));
        }
        else {
          float values[16];
          for (int i = 0; i < length; i++) {
            values[i] = float(e.values[i]);
          }
          RNA_property_float_set_array(&ptr, prop, values);
        }
      }
      break;
    }
    case NH_SCENE_RNA_TEXT:
      if (type == PROP_ENUM) {
        int value;
        if (!RNA_property_enum_value(C, &ptr, prop, e.text, &value)) {
          return NH_FAILED; /* Python raises TypeError for an unknown identifier */
        }
        if (write) {
          RNA_property_enum_set(&ptr, prop, value);
        }
      }
      else if (type == PROP_STRING) {
        if (write) {
          RNA_property_string_set(&ptr, prop, e.text);
        }
      }
      else {
        return NH_FAILED;
      }
      break;
    case NH_SCENE_RNA_ID: {
      if (type != PROP_POINTER) {
        return NH_FAILED;
      }
      PointerRNA value = PointerRNA_NULL;
      if (e.text != nullptr) {
        const short code = RNA_type_to_ID_code(RNA_property_pointer_type(&ptr, prop));
        ID *id = code ? BKE_libblock_find_name(bmain, code, e.text) : nullptr;
        if (id == nullptr) {
          return NH_STALE;
        }
        value = RNA_id_pointer_create(id);
      }
      if (write) {
        ReportList reports;
        BKE_reports_init(&reports, RPT_STORE | RPT_PRINT_HANDLED_BY_OWNER);
        RNA_property_pointer_set(&ptr, prop, value, &reports);
        const bool refused = BKE_reports_contain(&reports, RPT_ERROR);
        BKE_reports_free(&reports);
        if (refused) {
          return NH_FAILED;
        }
      }
      break;
    }
    default:
      return NH_MALFORMED;
  }
  if (write) {
    update(C, ptr, prop);
  }
  return NH_OK;
}

}  // namespace
}  // namespace blender

extern "C" int32_t nh_scene_rna_set(const NhSceneRna *entries, const uint64_t count)
{
  using namespace blender;
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_rna_check(entries, count);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  bContext *C = running_context();
  if (bmain == nullptr || C == nullptr) {
    return NH_FAILED;
  }
  /* pass 0 resolves and checks every entry, pass 1 writes: a refusal changes nothing */
  for (const bool write : {false, true}) {
    for (uint64_t i = 0; i < count; i++) {
      const int32_t status = set_rna(C, bmain, entries[i], write);
      if (status != NH_OK) {
        return status;
      }
    }
  }
  return NH_OK;
}

extern "C" int32_t nh_scene_data_new(const NhSceneDataNew *request, NhScenePublishResult *result)
{
  using namespace blender;
  if (result == nullptr || result->size != sizeof(NhScenePublishResult)) {
    return NH_MALFORMED;
  }
  if (result->version != NH_ABI_VERSION) {
    return NH_VERSION_MISMATCH;
  }
  std::memset(reinterpret_cast<char *>(result) + 8, 0, sizeof(NhScenePublishResult) - 8);
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_data_new_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  bContext *C = running_context();
  const DataCollection *kind = data_collection(request->code);
  PointerRNA self;
  if (bmain == nullptr || C == nullptr || kind == nullptr ||
      !collection_self(RNA_main_pointer_create(bmain), kind->collection, &self))
  {
    return NH_FAILED;
  }
  /* bpy.data.<collection>.new(name[, type]) */
  RnaCall call(self, "new");
  if (!call.string("name", request->name) ||
      (request->kind != nullptr && !call.string("type", request->kind)) || !call.call(C))
  {
    return NH_FAILED;
  }
  PointerRNA made = call.result(kind->parameter);
  if (made.data == nullptr || made.owner_id == nullptr) {
    return NH_FAILED;
  }
  result->session_uid = made.owner_id->session_uid;
  copy_name(result->mesh_name, *made.owner_id);
  return NH_OK;
}

extern "C" int32_t nh_scene_data_remove(const NhSceneDataRemove *request)
{
  using namespace blender;
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_data_remove_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  bContext *C = running_context();
  if (bmain == nullptr || C == nullptr) {
    return NH_FAILED;
  }
  for (uint64_t i = 0; i < request->count; i++) {
    if (BKE_libblock_find_name(bmain, short(request->codes[i]), request->names[i]) == nullptr) {
      return NH_STALE; /* nothing removed yet */
    }
  }
  for (uint64_t i = 0; i < request->count; i++) {
    const DataCollection *kind = data_collection(request->codes[i]);
    ID *id = BKE_libblock_find_name(bmain, short(request->codes[i]), request->names[i]);
    PointerRNA self;
    if (kind == nullptr || id == nullptr ||
        !collection_self(RNA_main_pointer_create(bmain), kind->collection, &self))
    {
      return NH_FAILED;
    }
    /* bpy.data.<collection>.remove(id) -- do_unlink defaults to True */
    PointerRNA target = RNA_id_pointer_create(id);
    RnaCall call(self, "remove");
    if (!call.pointer(kind->parameter, target) || !call.call(C)) {
      return NH_FAILED;
    }
  }
  return NH_OK;
}

extern "C" int32_t nh_scene_polylines(const NhScenePolylines *request)
{
  using namespace blender;
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_polylines_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  bContext *C = running_context();
  if (bmain == nullptr || C == nullptr) {
    return NH_FAILED;
  }
  ID *curve = BKE_libblock_find_name(bmain, ID_CU_LEGACY, request->curve);
  if (curve == nullptr) {
    return NH_STALE;
  }
  PointerRNA splines;
  if (!collection_self(RNA_id_pointer_create(curve), "splines", &splines)) {
    return NH_FAILED;
  }
  for (uint64_t s = 0; s < request->segments; s++) {
    /* spline = curve.splines.new('POLY') */
    PointerRNA spline;
    {
      RnaCall call(splines, "new");
      if (!call.string("type", "POLY") || !call.call(C)) {
        return NH_FAILED;
      }
      spline = call.result("spline");
    }
    /* spline.points.add(1) */
    PointerRNA points;
    if (spline.data == nullptr || !collection_self(spline, "points", &points)) {
      return NH_FAILED;
    }
    {
      RnaCall call(points, "add");
      if (!call.integer("count", 1) || !call.call(C)) {
        return NH_FAILED;
      }
    }
    /* point.co = (*vertex, 1) for the segment's two points */
    PropertyRNA *list = RNA_struct_find_property(&spline, "points");
    for (int k = 0; k < 2; k++) {
      PointerRNA point;
      if (list == nullptr || !RNA_property_collection_lookup_int(&spline, list, k, &point)) {
        return NH_FAILED;
      }
      PropertyRNA *co = RNA_struct_find_property(&point, "co");
      if (co == nullptr || RNA_property_array_length(&point, co) != 4) {
        return NH_FAILED;
      }
      const double *p = request->points + s * 6 + k * 3;
      const float value[4] = {float(p[0]), float(p[1]), float(p[2]), 1.0f};
      RNA_property_float_set_array(&point, co, value);
      update(C, point, co);
    }
  }
  return NH_OK;
}

extern "C" int32_t nh_scene_render(const NhSceneRender *request)
{
  using namespace blender;
  if (!BLI_thread_is_main()) {
    return NH_BUSY;
  }
  const int32_t checked = nh_scene_render_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  bContext *C = running_context();
  wmOperatorType *ot = WM_operatortype_find("RENDER_OT_render", true);
  if (C == nullptr || ot == nullptr) {
    return NH_FAILED;
  }
  /* bpy.ops.render.render(write_still=..., scene=name): EXEC_DEFAULT, no undo push */
  if (!WM_operator_poll_context(C, ot, wm::OpCallContext::ExecDefault)) {
    CTX_wm_operator_poll_msg_clear(C);
    return NH_FAILED;
  }
  PointerRNA ptr = WM_operator_properties_create_ptr(ot);
  WM_operator_properties_sanitize(&ptr, false);
  RNA_boolean_set(&ptr, "write_still", (request->flags & NH_SCENE_RENDER_WRITE_STILL) != 0);
  RNA_string_set(&ptr, "scene", request->scene);
  ReportList *reports = MEM_new<ReportList>("wmOperatorReportList");
  BKE_reports_init(reports, RPT_STORE | RPT_OP_HOLD | RPT_PRINT_HANDLED_BY_OWNER);
  WM_operator_call_py(C, ot, wm::OpCallContext::ExecDefault, &ptr, reports, false);
  const bool failed = BKE_reports_contain(reports, RPT_ERROR);
  BKE_reports_clear(reports);
  if ((reports->flag & RPT_FREE) == 0) {
    BKE_reports_free(reports);
    MEM_delete(reports);
  }
  else {
    reports->flag &= ~RPT_OP_HOLD;
  }
  WM_operator_properties_free(&ptr);
  return failed ? NH_FAILED : NH_OK;
}
