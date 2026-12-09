/* Native scene publication (blocker A5): DISPLAY data only, never document geometry.
 *
 * nh_scene_publish_display_mesh turns a checked display-mesh request (welded positions,
 * triangles, real-edge vertex pairs) into a mesh datablock and an object linked to the
 * named scene's collection. It reproduces, call for call, what the Python path did
 * through the bmesh and RNA APIs:
 *
 *   bmesh.new(); verts.new() per position; faces.new() per triangle, skipping a
 *   collapsed or already existing face; ops.recalc_face_normals(faces=all);
 *   ops.split_edges(edges=<existing real edges, in request order>) when any exist;
 *   ops.recalc_face_normals(faces=all); face.smooth = True for every face;
 *   bpy.data.meshes.new(name); bm.to_mesh(mesh); bpy.data.objects.new(name, mesh);
 *   scene.collection.objects.link(object)
 *
 * with the same user counts, dependency-graph tags and notifiers. Either both
 * datablocks are published or neither is. The Rust core (nh_scene_display_mesh_check)
 * refuses a malformed request before any Blender data is touched. */
#include "narwhal_host_core_abi.h"

#include <cstring>
#include <new>

#include "BLI_string.h"
#include "BLI_string_utf8.h"
#include "BLI_threads.h"
#include "BLI_vector.hh"

#include "DNA_collection_types.h"
#include "DNA_mesh_types.h"
#include "DNA_object_types.h"
#include "DNA_scene_types.h"

#include "BKE_collection.hh"
#include "BKE_global.hh"
#include "BKE_lib_id.hh"
#include "BKE_main.hh"
#include "BKE_material.hh"
#include "BKE_mesh.h"
#include "BKE_object.hh"

#include "DEG_depsgraph.hh"
#include "DEG_depsgraph_build.hh"
#include "DEG_depsgraph_query.hh"

#include "WM_api.hh"
#include "WM_types.hh"

#include "bmesh.hh"

namespace blender {

static_assert(sizeof(NhSceneDisplayMesh) == 80, "scene display mesh ABI");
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

void recalc_face_normals(BMesh *bm)
{
  BMO_op_callf(bm, BMO_FLAG_DEFAULTS, "recalc_face_normals faces=%af");
}

/* The Python path's BMesh, or nullptr with *r_status set. */
BMesh *display_bmesh(const NhSceneDisplayMesh &request, int32_t *r_status)
{
  BMeshCreateParams params{};
  params.use_toolflags = true;
  BMesh *bm = BM_mesh_create(&bm_mesh_allocsize_default, &params);
  bm->selectmode = SCE_SELECT_VERTEX;
  try {
    Vector<BMVert *> verts(int64_t(request.vertex_count));
    for (uint64_t i = 0; i < request.vertex_count; i++) {
      const double *p = request.positions + i * 3;
      const float co[3] = {float(p[0]), float(p[1]), float(p[2])};
      verts[int64_t(i)] = BM_vert_create(bm, co, nullptr, BM_CREATE_NOP);
    }
    for (uint64_t i = 0; i < request.triangle_count; i++) {
      const uint32_t *t = request.triangles + i * 3;
      if (t[0] == t[1] || t[1] == t[2] || t[0] == t[2]) {
        continue; /* `faces.new` refuses a repeated vertex */
      }
      BMVert *face_verts[3] = {verts[t[0]], verts[t[1]], verts[t[2]]};
      if (BM_face_exists(face_verts, 3) != nullptr) {
        continue; /* `faces.new` refuses an existing face */
      }
      if (BM_face_create_verts(bm, face_verts, 3, nullptr, BM_CREATE_NOP, true) == nullptr) {
        BM_mesh_free(bm);
        *r_status = NH_FAILED;
        return nullptr;
      }
    }
    if (bm->totface == 0) {
      BM_mesh_free(bm);
      *r_status = NH_SCENE_EMPTY;
      return nullptr;
    }
    recalc_face_normals(bm);
    Vector<BMEdge *> real;
    for (uint64_t i = 0; i < request.edge_count; i++) {
      const uint32_t *e = request.edges + i * 2;
      if (BMEdge *edge = BM_edge_exists(verts[e[0]], verts[e[1]])) {
        real.append(edge);
      }
    }
    if (!real.is_empty()) {
      BMOperator op;
      BMO_op_init(bm, &op, BMO_FLAG_DEFAULTS, "split_edges");
      BMO_slot_buffer_from_array(&op,
                                 BMO_slot_get(op.slots_in, "edges"),
                                 reinterpret_cast<BMHeader **>(real.data()),
                                 int(real.size()));
      BMO_op_exec(bm, &op);
      BMO_op_finish(bm, &op);
    }
    recalc_face_normals(bm);
    BMIter iter;
    BMFace *face;
    BM_ITER_MESH (face, &iter, bm, BM_FACES_OF_MESH) {
      BM_elem_flag_enable(face, BM_ELEM_SMOOTH);
    }
  }
  catch (...) {
    BM_mesh_free(bm);
    *r_status = NH_FAILED;
    return nullptr;
  }
  return bm;
}

void copy_name(char *out, const ID &id)
{
  BLI_strncpy(out, id.name + 2, NH_SCENE_NAME_MAX + 1);
}

}  // namespace
}  // namespace blender

extern "C" int32_t nh_scene_publish_display_mesh(const NhSceneDisplayMesh *request,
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
  const int32_t checked = nh_scene_display_mesh_check(request);
  if (checked != NH_OK) {
    return checked;
  }
  Main *bmain = G_MAIN;
  if (bmain == nullptr) {
    return NH_FAILED;
  }
  Scene *scene = reinterpret_cast<Scene *>(BKE_libblock_find_name(bmain, ID_SCE, request->scene));
  if (scene == nullptr || scene->master_collection == nullptr) {
    return NH_STALE;
  }
  Collection *collection = scene->master_collection;
  if (!DEG_is_original(collection) || !BKE_collection_is_content_editable(collection, nullptr)) {
    return NH_FAILED;
  }
  int32_t status = NH_OK;
  BMesh *bm = display_bmesh(*request, &status);
  if (bm == nullptr) {
    return status;
  }
  char name[MAX_ID_NAME - 2];
  validated_name(request->name, name);

  /* bpy.data.meshes.new(name) */
  Mesh *mesh = BKE_mesh_add(bmain, name);
  id_us_min(&mesh->id);
  WM_main_add_notifier(NC_ID | NA_ADDED, nullptr);

  /* bm.to_mesh(mesh); bm.free() */
  BMeshToMeshParams to_mesh{};
  to_mesh.update_shapekey_indices = true;
  to_mesh.calc_object_remap = true;
  BM_mesh_bm_to_me(bmain, bm, mesh, &to_mesh);
  DEG_id_tag_update(&mesh->id, ID_RECALC_GEOMETRY_ALL_MODES);
  BM_mesh_free(bm);

  /* bpy.data.objects.new(name, mesh) */
  id_us_plus(&mesh->id);
  Object *object = BKE_object_add_only_object(bmain, OB_MESH, name);
  object->data = &mesh->id;
  BKE_object_materials_sync_length(bmain, object, &mesh->id);
  WM_main_add_notifier(NC_ID | NA_ADDED, nullptr);

  /* scene.collection.objects.link(object) */
  if (!BKE_collection_object_add(bmain, collection, object)) {
    BKE_id_delete(bmain, object);
    BKE_id_delete(bmain, mesh);
    return NH_FAILED;
  }
  DEG_id_tag_update(&collection->id, ID_RECALC_SYNC_TO_EVAL);
  DEG_relations_tag_update(bmain);
  WM_main_add_notifier(NC_OBJECT | ND_DRAW, &object->id);

  result->vertices = uint32_t(mesh->verts_num);
  result->edges = uint32_t(mesh->edges_num);
  result->faces = uint32_t(mesh->faces_num);
  result->session_uid = object->id.session_uid;
  copy_name(result->object_name, object->id);
  copy_name(result->mesh_name, mesh->id);
  return NH_OK;
}
