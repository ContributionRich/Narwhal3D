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
#include "BLI_vector.hh"

#include "DNA_collection_types.h"
#include "DNA_mesh_types.h"
#include "DNA_object_types.h"
#include "DNA_scene_types.h"

#include "BKE_collection.hh"
#include "BKE_customdata.hh"
#include "BKE_global.hh"
#include "BKE_lib_id.hh"
#include "BKE_main.hh"
#include "BKE_material.hh"
#include "BKE_mesh.h"
#include "BKE_mesh_types.hh"
#include "BKE_object.hh"

#include "DEG_depsgraph.hh"
#include "DEG_depsgraph_build.hh"
#include "DEG_depsgraph_query.hh"

#include "WM_api.hh"
#include "WM_types.hh"

#include "bmesh.hh"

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

Collection *editable_collection(Collection *collection)
{
  if (collection == nullptr || !DEG_is_original(collection) ||
      !BKE_collection_is_content_editable(collection, nullptr))
  {
    return nullptr;
  }
  return collection;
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

  /* bpy.data.objects.new(name, mesh) */
  id_us_plus(&mesh->id);
  Object *object = BKE_object_add_only_object(bmain, OB_MESH, name);
  object->data = &mesh->id;
  BKE_object_materials_sync_length(bmain, object, &mesh->id);
  WM_main_add_notifier(NC_ID | NA_ADDED, nullptr);

  /* <collection>.objects.link(object) */
  if (!BKE_collection_object_add(bmain, collection, object)) {
    BKE_id_delete(bmain, object);
    BKE_id_delete(bmain, mesh);
    return NH_FAILED;
  }
  DEG_id_tag_update(&collection->id, ID_RECALC_SYNC_TO_EVAL);
  DEG_relations_tag_update(bmain);
  WM_main_add_notifier(NC_OBJECT | ND_DRAW, &object->id);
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
    return request->mode == NH_SCENE_MODE_REPLACE ? replace(bmain, *request, result) :
                                                    create(bmain, *request, result);
  }
  catch (...) {
    /* An allocation failure while building, before any datablock exists. */
    return NH_FAILED;
  }
}
