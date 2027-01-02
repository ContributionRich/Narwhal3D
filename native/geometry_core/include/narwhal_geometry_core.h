/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_GEOMETRY_CORE_H
#define NARWHAL_GEOMETRY_CORE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum {
  NARWHAL_GEOMETRY_CORE_ABI_VERSION = 4
};

#define NARWHAL_GEOMETRY_MAX_BUFFER_BYTES (UINT64_C(512) * UINT64_C(1024) * UINT64_C(1024))
#define NARWHAL_GEOMETRY_LOCAL_MOVE_ZERO_TRANSLATION (1.0e-14)
#define NARWHAL_GEOMETRY_LOCAL_MOVE_MAX_NORMAL_JUMP (2.0e-6)
#define NARWHAL_GEOMETRY_LOCAL_MOVE_MAX_CANDIDATES UINT32_C(25)
#define NARWHAL_GEOMETRY_LOCAL_MOVE_EDGE_SAMPLES UINT32_C(33)
#define NARWHAL_GEOMETRY_MAX_DECODED_FACES UINT64_C(100000)
#define NARWHAL_GEOMETRY_MAX_DECODED_EDGES UINT64_C(500000)
#define NARWHAL_GEOMETRY_MAX_DECODED_VERTICES UINT64_C(500000)

enum NarwhalGeometryCapability {
  NARWHAL_GEOMETRY_CAP_MAKE_BOX_BREP = UINT64_C(1) << 0,
  NARWHAL_GEOMETRY_CAP_INSPECT_BREP = UINT64_C(1) << 1,
  NARWHAL_GEOMETRY_CAP_BINTOOLS_NO_TRIANGULATION = UINT64_C(1) << 2,
  NARWHAL_GEOMETRY_CAP_EXACT_MASS_PROPERTIES = UINT64_C(1) << 3,
  NARWHAL_GEOMETRY_CAP_TOPOLOGY_LOCAL_MOVE = UINT64_C(1) << 4,
  NARWHAL_GEOMETRY_CAP_EDIT_SESSIONS = UINT64_C(1) << 5,
  NARWHAL_GEOMETRY_CAP_SWEEP1_PARALLEL = UINT64_C(1) << 6,
  NARWHAL_GEOMETRY_CAP_SWEEP1_FREEFORM = UINT64_C(1) << 7,
  NARWHAL_GEOMETRY_CAP_PREPARE_FREEFORM = UINT64_C(1) << 8,
  NARWHAL_GEOMETRY_CAP_JOIN_EXACT = UINT64_C(1) << 9,
  NARWHAL_GEOMETRY_CAP_CAP_EXACT = UINT64_C(1) << 10
};

enum NarwhalGeometryComponentKind {
  NARWHAL_GEOMETRY_COMPONENT_FACE = 1,
  NARWHAL_GEOMETRY_COMPONENT_EDGE = 2,
  NARWHAL_GEOMETRY_COMPONENT_VERTEX = 3
};

enum NarwhalGeometryValidationMode {
  NARWHAL_GEOMETRY_VALIDATION_LIVE = 1,
  NARWHAL_GEOMETRY_VALIDATION_COMMIT = 2
};

enum NarwhalGeometryStatus {
  NARWHAL_GEOMETRY_OK = 0,
  NARWHAL_GEOMETRY_ERROR_INVALID_ARGUMENT = -1,
  NARWHAL_GEOMETRY_ERROR_LIMIT_EXCEEDED = -2,
  NARWHAL_GEOMETRY_ERROR_BUFFER_TOO_SMALL = -3,
  NARWHAL_GEOMETRY_ERROR_KERNEL_FAILURE = -4,
  NARWHAL_GEOMETRY_ERROR_MALFORMED_BREP = -5,
  NARWHAL_GEOMETRY_ERROR_UNEXPECTED_FAILURE = -6,
  NARWHAL_GEOMETRY_ERROR_POLICY_REFUSED = -7,
  NARWHAL_GEOMETRY_ERROR_SMOOTHNESS_CREASE = -8,
  NARWHAL_GEOMETRY_ERROR_INVALID_HANDLE = -9
};

enum NarwhalGeometryRefusalReason {
  NARWHAL_GEOMETRY_REFUSAL_NONE = 0,
  NARWHAL_GEOMETRY_REFUSAL_INPUT_NOT_AIRTIGHT = 1,
  NARWHAL_GEOMETRY_REFUSAL_INDEX_OUTSIDE = 2,
  NARWHAL_GEOMETRY_REFUSAL_DEGENERATE = 3,
  NARWHAL_GEOMETRY_REFUSAL_UNSUPPORTED_BOUNDARY = 4,
  NARWHAL_GEOMETRY_REFUSAL_STRICT_CONTAINMENT = 5,
  NARWHAL_GEOMETRY_REFUSAL_TOPOLOGY = 6,
  NARWHAL_GEOMETRY_REFUSAL_NO_CANDIDATE = 7,
  NARWHAL_GEOMETRY_REFUSAL_AMBIGUOUS = 8,
  NARWHAL_GEOMETRY_REFUSAL_SMOOTHNESS = 9,
  NARWHAL_GEOMETRY_REFUSAL_TOLERANCE = 10,
  NARWHAL_GEOMETRY_REFUSAL_SELF_INTERSECTION = 11,
  NARWHAL_GEOMETRY_REFUSAL_RESOURCE_LIMIT = 12
};

enum NarwhalGeometryQualityScope {
  NARWHAL_GEOMETRY_QUALITY_RECONSTRUCTED_FACES = 1U << 0,
  NARWHAL_GEOMETRY_QUALITY_BSPLINE_BOUNDARY = 1U << 1,
  NARWHAL_GEOMETRY_QUALITY_INTERNAL_KNOT = 1U << 2,
  NARWHAL_GEOMETRY_QUALITY_MOVED_VERTEX_MAPPING = 1U << 3,
  NARWHAL_GEOMETRY_QUALITY_MAPPED_INCIDENCE = 1U << 4,
  NARWHAL_GEOMETRY_QUALITY_UNCHANGED_GEOMETRY = 1U << 5
};

/* Additive ABI-4 exact sewing candidate. Input: BinTools compound containing
 * faces, shells, or solids; output: compound with one child per connected result.
 * Existing solids pass through, never fuse. Closed valid oriented shells become
 * solids; open groups are never capped. No approximation/healing fallback.
 * Tolerance is the caller-qualified sewing distance >=1e-9, finite with a
 * representable square; no document-unit/global modeling-distance ceiling.
 * It must not exceed 1/4 of any source face's largest bounding span or any
 * nondegenerate edge's OCCT arc length. Source tolerance metadata must fit too.
 * This is OURS conservative unit-covariant feature admission, not tolerance
 * clipping. Surface/trim identity and validity checks remain mandatory.
 * At most 4096 edge / 8192 vertex / 4096 face occurrences across direct inputs
 * are admitted before copying/analysis. The document 2x policy is NOT applied here.
 * At most 256 input children / 256 non-solid faces. Ambiguous, nonmanifold,
 * orientation-changing or surface/domain-changing sewing is refused (-7).
 * Returns byte count; NULL output with zero capacity queries required bytes.
 * No input/output overlap; refusal/short buffer leaves output untouched.
 */
/* Live-shape NURBS conversion with exact angular endpoint support construction.
 * Raw untrusted BinTools decoding requires the same supervised boundary. */
int64_t narwhal_geometry_core_nurbs_convert_seam_safe_v1(const uint8_t*, size_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_master_brep_kind_v1(const uint8_t*, size_t, uint32_t);
int64_t narwhal_geometry_core_nurbs_control_points_v1(const uint8_t*, size_t, double*, size_t);
int64_t narwhal_geometry_core_cage_pole_map_v1(const uint8_t*, size_t, int32_t, int32_t,
    int32_t (*)(double*, size_t), int32_t (*)(const uint8_t*, size_t), double*, uint8_t*, size_t);
int64_t narwhal_geometry_core_document_cache_flags_v1(const uint8_t*, size_t, uint32_t, uint32_t, uint8_t*, size_t);
typedef struct { double volumes[2]; int32_t support; int32_t detail; int32_t retried; int32_t converted; } NarwhalDocumentDifferencesV1;
int64_t narwhal_geometry_core_document_differences_v1(const uint8_t*, size_t, const uint8_t*, size_t, uint32_t, uint32_t, NarwhalDocumentDifferencesV1*);
int64_t narwhal_geometry_core_face_covers_translated_v1(const uint8_t*, size_t, const uint8_t*, size_t, const double*, int32_t*);
int64_t narwhal_geometry_core_shape_facts_v1(const uint8_t*, size_t, uint64_t*);
int64_t narwhal_geometry_core_face_summaries_v1(const uint8_t*, size_t, double*, size_t);
int64_t narwhal_geometry_core_face_edge_descriptors_v1(const uint8_t*, size_t, uint32_t, int64_t*, size_t);
/* v1 with the tangency angle in radians (0..pi): (brep, len, 1-based face, angle, out, capacity). */
int64_t narwhal_geometry_core_face_edge_descriptors_v2(const uint8_t*, size_t, uint32_t, double, int64_t*, size_t);
int64_t narwhal_geometry_core_nearest_face_v1(const uint8_t*, size_t, uint32_t, const double*, double*);
int64_t narwhal_geometry_core_edge_chain_records_v1(const uint8_t*, size_t, double*, size_t);
/* One compound holding BinTools shapes: input = repeated [u64 LE length][BinTools bytes];
 * returns the compound's BinTools byte count (no triangulation), copying when capacity
 * holds it; parts are decoded independently (no shared sub-shapes). */
int64_t narwhal_geometry_core_compound_v1(const uint8_t*, size_t, uint8_t*, size_t);
/* DISPLAY mesh of exact BinTools bytes (never document geometry; a mesh-free copy is meshed).
 * (input, len, deflection, angle, flags bit0 = visible B-Rep edge pairs, codec 0 = live
 * viewport / 1-4 = frozen document proxy codecs, out, capacity f64s, detail, detail_cap).
 * out = [vertices, triangles, edges, xyz..., abc... (0-based), ab... (0-based)]. Returns the
 * value count (two-pass: a short capacity keeps the result for the next identical call);
 * negative error + NUL detail ("tessellation produced no triangles"). */
int64_t narwhal_geometry_core_display_mesh_v1(const uint8_t*, size_t, double, double, uint32_t, uint32_t, double*, size_t, char*, size_t);
/* Pickable parts (occt_backend.subobject_topology): (input, len, deflection, angle, out,
 * capacity f64s, detail, detail_cap). out = [faces, kept_edges, vertices, per face (id =
 * position): triangles, 9 * triangles corner xyz (display mesh, outward), per kept edge: id,
 * points, 3 * points (exact curve samples; degenerated edges absent), 3 * vertices]. Two-pass;
 * negative error + NUL detail. */
int64_t narwhal_geometry_core_subobject_topology_v1(const uint8_t*, size_t, double, double, double*, size_t, char*, size_t);
/* occt_backend.planar_polyhedron: (input, len, out, capacity f64s, detail, detail_cap) ->
 * [vertices, xyz..., edges, (a, b)..., faces, per face: loops, per loop: corners, ids...],
 * ids 1-based in the unique maps, outer loop first and outward. Refusals are negative with a
 * NUL detail ("the object is not one closed solid", "edge 3 is CURVED", ...). */
int64_t narwhal_geometry_core_planar_polyhedron_v1(const uint8_t*, size_t, double*, size_t, char*, size_t);
/* occt_backend.local_subobject_signature / _local_tolerances: (brep, len, component 0 tolerances
 * | 1 face | 2 edge | 3 vertex | 4 local_continuity_report | 5 edge_adjacent_face_indices,
 * 1-based index, out, capacity,
 * detail, detail_cap) -> UTF-8 JSON
 * length (written only when capacity holds it), or negative error with detail. */
int64_t narwhal_geometry_core_subobject_signature_v1(const uint8_t*, size_t, uint32_t, uint64_t,
                                                     uint8_t*, size_t, char*, size_t);
/* occt_backend.face_loops / _edge_recipe / _edge_dict: (brep, len, nurbs_only, out, capacity,
 * detail, detail_cap) -> UTF-8 JSON [[curve...] per loop] length (written only when capacity holds
 * it). A FACE gives outer then holes in walking order, a larger shape every unique face's loops,
 * an EDGE [[itself]]; each curve keeps its type (line/arc) unless nurbs_only. Negative: error. */
int64_t narwhal_geometry_core_face_loops_v1(const uint8_t*, size_t, uint32_t, uint8_t*, size_t,
                                            char*, size_t);
/* occt_backend.face_plane: (face brep, len, out[12] origin x y outward-normal) -> 1 planar,
 * 0 not planar, negative error. */
int64_t narwhal_geometry_core_face_plane_v1(const uint8_t*, size_t, double*);
/* occt_backend.face_uv_info + point_uv_on_face: (face brep, len, points xyz, count, tol, out,
 * capacity = 6 + 2*count) -> out [u0 u1 v0 v1 u_period v_period, (u v) per point]; returns the
 * value count or a negative error. A shape holding exactly one face is accepted. */
int64_t narwhal_geometry_core_face_uv_v1(const uint8_t*, size_t, const double*, size_t, double,
                                         double*, size_t);
/* occt_backend.document_planar_normalized_types: (brep, len, tolerance, out, capacity) -> UTF-8
 * JSON {label: count} length (written only when capacity holds it), negative on error. */
int64_t narwhal_geometry_core_planar_normalized_types_v1(const uint8_t*, size_t, double, uint8_t*,
                                                         size_t);
/* occt_backend.unique_faces/_unique_edges/_unique_vertices: (brep, len, kind 1 face | 2 edge |
 * 3 vertex, out, capacity) -> packed [u64 LE length][BinTools bytes] per unique sub-shape in
 * TopExp::MapShapes order; returns the packed length (written only when capacity holds it). */
int64_t narwhal_geometry_core_exact_face_part_v1(const uint8_t*, size_t, uint32_t, uint8_t*, size_t, uint32_t*);
int64_t narwhal_geometry_core_subshapes_v1(const uint8_t*, size_t, uint32_t, uint8_t*, size_t);
/* occt_backend.incident_ids: (brep, len, kind, 1-based index, other kind, out ids, capacity,
 * detail, detail_cap) -> id count: parts of `other` below the part in first-met order, or
 * containing it ascending. Negative with a NUL detail when refused (out of range). */
int64_t narwhal_geometry_core_incidence_v1(const uint8_t*, size_t, uint32_t, uint64_t, uint32_t,
                                           uint64_t*, size_t, char*, size_t);
/* Part facts by unique-map id (kind 1 face / 2 edge / 3 vertex, index 1-based) -> out[5] =
 * [type, degenerated, x, y, z]: GeomAbs surface/curve type, edge parameter midpoint or the
 * vertex point. -1 with *count = part count when the index is out of range. */
int64_t narwhal_geometry_core_part_info_v1(const uint8_t*, size_t, uint32_t, uint64_t, double*,
                                           uint64_t*);
/* FROZEN schema-1 summary volume: plain BRepGProp::VolumeProperties at 1e-13 into *out. */
int64_t narwhal_geometry_core_schema1_volume_v1(const uint8_t*, size_t, double*);
/* This kernel's current BinTools format version. */
int64_t narwhal_geometry_core_binary_format_v1(void);
/* Bound this kernel's default OCCT thread pool (0 only reads it) -> its thread count, negative
 * error. */
int64_t narwhal_geometry_core_validation_threads_v1(uint32_t);
/* Exact interior G1 breaks (one degree) of the 3D curve of the ONE edge in the BinTools input
 * -> count (written when it fits out_cap; none unless a B-spline). -7 undefined tangent. */
int64_t narwhal_geometry_core_kink_parameters_v1(const uint8_t*, size_t, double*, size_t);
/* Oriented end points [first xyz, last xyz] of unique edge `index` (1-based) -> 0; -1 with
 * *count = edge count when out of range; -7 for a degenerated edge or a missing vertex. */
int64_t narwhal_geometry_core_edge_ends_v1(const uint8_t*, size_t, uint64_t, double*, uint64_t*);
/* `per` points along the ONE wire in the input at the midpoints of equal composite-parameter
 * steps -> out[3 * per]; 0 or a negative error. */
int64_t narwhal_geometry_core_wire_samples_v1(const uint8_t*, size_t, uint32_t, double*);
/* How each split curve meets a ONE-face surface: UTF-8 JSON {"a": recipe, "curves":
 * [[curve, normal|null], ...]} -> one code per curve into out (0 on the surface, 1 projected
 * along its plane normal, 2 pulled by closest points, 3 misses). Returns the curve count
 * (codes written when capacity holds them); negative error + NUL detail. */
int64_t narwhal_geometry_core_split_curve_report_v1(const uint8_t*, size_t, uint8_t*, size_t, char*, size_t);
int64_t narwhal_geometry_core_face_normal_samples_v1(const uint8_t*, size_t, const double*, size_t, const double*, size_t, double*, size_t);
/* Exact outward normals at points on each face (MapShapes order; counts[i] points of face i).
 * out holds 3 * n values; returns 0 or a negative error. */
int64_t narwhal_geometry_core_face_point_normals_v1(const uint8_t*, size_t, const uint64_t*, size_t, const double*, size_t, double*);
/* occt_backend.shape_from_brep_data: foreign B-Rep JSON -> exact BinTools bytes. Returns the
 * byte count (two-pass: a short capacity keeps the result for the next identical call);
 * report[0] airtight solid, report[1] collapsed edges; negative error + NUL detail. */
int64_t narwhal_geometry_core_shape_from_brep_data_v1(const uint8_t*, size_t, double, double, uint8_t*, size_t, double*, uint8_t*, size_t);
/* occt_backend.wire_from_curve (joined 0: one curve dict JSON) / wire_from_curves (joined 1:
 * a list) -> exact BinTools wire bytes; byte count, negative error + NUL detail. */
int64_t narwhal_geometry_core_wire_from_curve_v1(const uint8_t*, size_t, uint32_t, uint8_t*, size_t, uint8_t*, size_t);
/* occt_backend.transform, non-similarity path: BinTools in, row-major 4x4, recognise (0/1)
 * -> GTransform'd exact BinTools; byte count (two-pass cached), negative error + NUL detail. */
int64_t narwhal_geometry_core_general_transform_v1(const uint8_t*, size_t, const double*, uint32_t, uint8_t*, size_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_mass_properties_v1(const uint8_t*, size_t, uint32_t, double*);
/* Area (solid 0) or volume (solid 1) second moments of BinTools bytes: 20 values,
 * {mass, centroid xyz, centroidal Ixx Iyy Izz, products Pxy Pxz Pyz} then their errors. */
int64_t narwhal_geometry_core_moments_v1(const uint8_t*, size_t, uint32_t, double*);
/* Hydrostatics of BinTools hull bytes below z = waterline (symmetric 0/1, longitude 0 X / 1 Y):
 * 12 values, see moments.rs. */
int64_t narwhal_geometry_core_hydrostatics_v1(const uint8_t*, size_t, double, uint32_t, uint32_t, double*);
/* Exact facts of up to `count` (1..1024) unique faces (kind 1), edges (2) or vertices (3) from
 * 0-based `first`, as UTF-8 JSON {"total", "rows"}; see sub_objects.rs. Byte count (two-pass). */
int64_t narwhal_geometry_core_sub_objects_v1(const uint8_t*, size_t, uint32_t, size_t, size_t, uint8_t*, size_t);
/* The shape's numbered topology and geometry as int64s in 2^-24 steps: equal for two encodings of
 * one shape; hash it to pin part indices. Byte count (two-pass). */
int64_t narwhal_geometry_core_shape_identity_v1(const uint8_t*, size_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_tight_bbox_v1(const uint8_t*, size_t, uint32_t, double*);
int64_t narwhal_geometry_core_edge_curves_v1(const uint8_t*, size_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_extrusion_creases_v1(const uint8_t*, size_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_wireframe_isocurves_v1(const uint8_t*, size_t, uint32_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_visible_outlines_v1(const uint8_t*, size_t, const double*, uint32_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_brep_description_v1(const uint8_t*, size_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_distances_v1(const uint8_t*, size_t, const double*, size_t, double*);
int64_t narwhal_geometry_core_subshape_distances_v1(const uint8_t*, size_t, uint32_t, const double*, size_t, double*, size_t);
int64_t narwhal_geometry_core_minimum_distance_v1(const uint8_t*, size_t, const uint8_t*, size_t, double*);
int64_t narwhal_geometry_core_step_import_v1(const char*, const char*, uint8_t*, size_t);

/* Exact volume: output[5] = {volume, cx, cy, cz, error}; centre NaN for zero volume.
 * eps in (0, 1) is the integration epsilon; only_closed (0/1) counts only closed shells.
 * Faces on a linear extrusion of a knotted B-spline are integrated span by span. */
int32_t narwhal_geometry_core_volume_properties_v1(const uint8_t*, size_t, double, uint32_t, double*);

/* Exact area: output[5] = {area, cx, cy, cz, error}.
 * eps in (0, 1) is the integration epsilon. Faces on a linear extrusion of a knotted
 * B-spline are measured on their exact NURBS conversion, split at its knots. */
int32_t narwhal_geometry_core_surface_properties_v1(const uint8_t*, size_t, double, double*);

/* Exact planar closure: explicit document tolerance, one airtight solid or refusal.
 * No partial result. Query with NULL output/capacity 0, then fill caller storage.
 * IMPORTANT: post-decode budgets do not bound BinTools::Read allocations. All
 * untrusted C ABI decode/verification calls require a hard memory/time supervisor;
 * the application's cap_worker.py provides that boundary. */
int64_t narwhal_geometry_core_cap_exact_v1(const uint8_t*, size_t, double, uint8_t*, size_t);
/* DeleteFace (OURS): the master without faces[0..count) (0-based MapShapes order) as one open
 * shell master, BinTools at format 1..4; kept faces untouched; invalid results refused (-7). */
int64_t narwhal_geometry_core_delete_faces_v1(const uint8_t*, size_t, const uint32_t*, size_t, uint32_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_merge_edges_v1(const uint8_t*, size_t, uint32_t, uint32_t, uint32_t, uint8_t*, size_t);
/* JoinEdge (OURS): input = a compound of the one or two picked shapes; naked edge a of its first and b of its
 * last part (0-based MapShapes order there) become one shared edge whose tolerance covers their separation.
 * report[5] = {separation, joined tolerance, naked edges left, closed, refusal reason}; BinTools at format 1..4. */
int64_t narwhal_geometry_core_join_edges_v1(const uint8_t*, size_t, uint32_t, uint32_t, double, uint32_t, double*, uint8_t*, size_t);
/* RebuildEdges (OURS): edges farther than the tolerance from their faces get a new 3-D curve from the faces' trims;
 * 0: none was. report[8] = {edges rebuilt, largest distance before, after, approximated, edges still off, largest
 * distance of those, refusal reason, largest tolerance of the rebuilt edges and their ends}; BinTools at format 1..4. */
int64_t narwhal_geometry_core_rebuild_edges_v1(const uint8_t*, size_t, double, uint32_t, double*, uint8_t*, size_t);
/* EdgeContinuity (OURS): input = a compound of the one or two picked shapes; the two faces at edge a of its first
 * part (shared != 0), or those at the naked edges a of its first and b of its last part, compared at samples
 * parameters of edge a. 11 doubles each: point, point, distance, angle (radians), curvature, curvature, defined. */
int32_t narwhal_geometry_core_edge_continuity_v1(const uint8_t*, size_t, uint32_t, uint32_t, int32_t, uint32_t, double*, uint32_t*);
/* DraftAnglePoint (OURS): the point of the face nearest near[3] where asin(outward normal . pull[3]) is angle
 * degrees, by Newton steps on the exact surface. report[6] = {x, y, z, face (0-based MapShapes order), angle reached,
 * refusal reason (1 no face, 2 not reached near the point, 3 no normal there)}; 0 or a negative core error. */
int64_t narwhal_geometry_core_draft_angle_point_v1(const uint8_t*, size_t, const double*, const double*, double, double*);
/* RemoveAllNakedMicroEdges (OURS): naked edges shorter than the tolerance are taken out of their loops (ShapeFix);
 * 0: none was. report[3] = {edges removed, naked micro edges left, refusal reason (1 invalid result, 2 no faces)};
 * BinTools at format 1..4. */
int64_t narwhal_geometry_core_remove_naked_micro_edges_v1(const uint8_t*, size_t, double, uint32_t, double*, uint8_t*, size_t);
/* Face edits (OURS): op 1 border edges, 2 untrim, 3 merge coplanar, 4 remove holes of faces[0..count),
 * 5 untrim the loop of edge faces[0], 6 that loop's edges, 9 face faces[0] alone with natural outer bounds
 * and its holes, 10 its outer loop's edges
 * (0-based MapShapes order; limit = largest hole loop length, <= 0 all); BinTools at format 1..4; refusals -7. */
int64_t narwhal_geometry_core_face_edit_v1(const uint8_t*, size_t, uint32_t, const uint32_t*, size_t, double, uint32_t, uint8_t*, size_t);
/* ConnectSrf (OURS): single planar face a (straight edge edge_a) and b (edge_b) extended and trimmed to
 * the line where they meet; which 0 writes a's result, 1 b's, BinTools at format 1..4; refusals -7 with
 * *reason 1 not planar, 2 cannot meet, 3 edge not straight, 4 line crosses the edge, 5 not one face, 6 bad edge. */
int64_t narwhal_geometry_core_connect_srf_v1(const uint8_t*, size_t, uint32_t, const uint8_t*, size_t, uint32_t, uint32_t, uint32_t, uint8_t*, size_t, int32_t*);
/* Solid edits (OURS): op 1 Inset planar face index by params[0], Depth params[1]; 2 SolidRepair sew naked edges
 * within params[0]; 3 ReplaceEdge edge index by the one-curve shape extra within params[0]. report[4], BinTools at
 * format 1..4 (0 bytes: nothing changed); refusals -7 with *reason (see cpp/solid_edit.inc). */
int64_t narwhal_geometry_core_solid_edit_v1(const uint8_t*, size_t, uint32_t, uint32_t, const double*, const uint8_t*, size_t, uint32_t, uint8_t*, size_t, double*, int32_t*);
/* SelVolumeObject (OURS): out[i] = 1 when part i lies completely inside the closed solid, 0 not, 2 undecided. Part i: kinds[i]
 * (0 BinTools, 1 points, 2 polyline, 3 triangles; f64 xyz) and lengths[i] bytes of data; -7 with *reason 1: not a closed solid. */
int32_t narwhal_geometry_core_inside_solid_v1(const uint8_t*, size_t, const uint8_t*, const size_t*, size_t, const uint8_t*, size_t, double, uint8_t*, int32_t*);
/* ThicknessAnalysis (OURS): out[i] = the distance from points[i] along directions[i] to the next boundary of one
 * closed solid (+inf: none); -7 with *reason 1: not a closed solid. */
int32_t narwhal_geometry_core_wall_thickness_v1(const uint8_t*, size_t, const double*, const double*, size_t, double*, int32_t*);
/* SphereTangentToThreeSurfaces (OURS): three BinTools shapes (lengths[3], one after the other), a pick point on
 * each (9 f64s) and a radius; out[12] = centre, then the three tangent points. -7 with *reason 2 no meeting
 * point, 3 no convergence, 4 a tangent point off its face, 5 no face near a pick. */
int32_t narwhal_geometry_core_sphere_tangent_v1(const uint8_t*, size_t, const size_t*, const double*, double, double*, int32_t*);
/* Bounce (OURS): for each ray (points[i], directions[i]) the nearest hit farther than skip on any exact face
 * (open surfaces too); out[7i..7i+7] = distance (+inf: none), point, unit face normal. */
int32_t narwhal_geometry_core_ray_hits_v1(const uint8_t*, size_t, const double*, const double*, size_t, double, double*);
/* PushPull (OURS): the planar faces[0..count) (0-based) of one closed solid offset by distance (> 0 outward), the
 * surrounding faces extended or trimmed on their own surfaces; BinTools at format 1..4; refusals -7 with *reason
 * 1 not a closed solid, 2 bad face, 3 not planar, 4 surrounding surface, 5 an edge vanishes, 6 runs into the solid, 7 invalid. */
int64_t narwhal_geometry_core_push_pull_v1(const uint8_t*, size_t, const uint32_t*, size_t, double, uint32_t, uint8_t*, size_t, int32_t*);
/* What an edge (0-based) of a master is to each face it bounds (OURS): 4 * face index, + 1 on its outer loop,
 * + 2 a seam or degenerate edge of it, one uint32 a face; returns their number, -7 no such edge. */
int64_t narwhal_geometry_core_edge_borders_v1(const uint8_t*, size_t, uint32_t, uint32_t*, size_t);
/* Silhouette (OURS): exact outline edges of a master for a parallel view along direction[3]; BinTools at
 * format 1..4; -7 nothing to outline, -8 a face whose outline is no analytic curve. */
int64_t narwhal_geometry_core_silhouette_v1(const uint8_t*, size_t, const double*, uint32_t, uint8_t*, size_t);
/* Silhouette from an eye point (OURS): as silhouette_v1 for a perspective view from eye[3]; a torus is -8. */
int64_t narwhal_geometry_core_silhouette_from_v1(const uint8_t*, size_t, const double*, uint32_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_view_lines_v1(const uint8_t*, size_t, const double*, uint8_t*, size_t);
/* SplitFace (OURS): face (0-based) of the master split in place along its own isocurve(s) through the
 * point nearest point[3] (direction 0 U, 1 V, 2 both); BinTools at format 1..4; -7 refused. */
int64_t narwhal_geometry_core_face_split_v1(const uint8_t*, size_t, uint32_t, const double*, uint32_t, uint32_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_face_split_polyline_v1(const uint8_t*, size_t, uint32_t, const double*, size_t, uint32_t, uint8_t*, size_t);
/* CutVolume (OURS): BRepAlgoAPI_Common of two masters (a, a_len, b, b_len), BinTools at format 1..4. */
int64_t narwhal_geometry_core_shape_common_v1(const uint8_t*, size_t, const uint8_t*, size_t, uint32_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_surface_split_v1(const uint8_t*, size_t, const uint8_t*, size_t, const double*, uint32_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_compound_part_v1(const uint8_t*, size_t, uint32_t, uint32_t, uint8_t*, size_t);
/* CreateSolid (OURS): the closed solids the children of the BinTools compound input enclose
 * (BOPAlgo_MakerVolume, exact faces), as a compound of valid closed solids at format 1..4;
 * nothing enclosed is refused (-7). (input, len, format, out, capacity); two-pass. */
int64_t narwhal_geometry_core_make_volume_v1(const uint8_t*, size_t, uint32_t, uint8_t*, size_t);
/* Split Isocurve (OURS): the one face's own isocurves through points[0..3*count) as a compound of
 * edges (direction 0 U, 1 V, 2 both), BinTools at format 1..4; a point off the surface is refused (-7). */
int64_t narwhal_geometry_core_isocurve_tools_v1(const uint8_t*, size_t, const double*, uint32_t, uint32_t, uint32_t, uint8_t*, size_t);
/* Part transform (OURS): the one solid with parts[0..count) of kind (1 face, 2 edge, 3 vertex;
 * 0-based MapShapes order) moved by a row-major 4x4 similarity (rotate/scale about p:
 * T(p) L T(-p)), adjacent faces re-solved exactly (plane; coaxial cylinder/cone), BinTools at
 * format 1..4. -1 bad argument/non-similarity; -7 refused with *reason: 1 not one solid,
 * 2 bad part, 3 curved edge to a fixed vertex, 4 face not planar, 5 curved face not
 * re-solvable, 6 invalid result, 7 plane with inner loops. */
int64_t narwhal_geometry_core_part_transform_v1(const uint8_t*, size_t, uint32_t, const uint32_t*, size_t, const double*, uint32_t, uint8_t*, size_t, int32_t*);
/* Face control points (OURS): the one face's NURBS surface (a plane as its degree-1 NURBS over
 * the face's UV box) with control points moved by count records [i, j, dx, dy, dz]
 * (0-based); knots unchanged, so every trim keeps its exact 2D curve. BinTools at format 1..4.
 * -1 bad argument; -7 refused with *reason: 1 not one face, 2 surface type, 3 index,
 * 4 parametrization, 5 trim, 6 invalid result. */
int64_t narwhal_geometry_core_face_points_v1(const uint8_t*, size_t, const double*, size_t, uint32_t, uint8_t*, size_t, int32_t*);
/* Document masters (native host): schema-1 summary (24 doubles) and exact similarity transform. */
const char* narwhal_geometry_core_kernel_version_v1(void);
int64_t narwhal_geometry_core_shape_value_v1(const uint8_t*, size_t, uint32_t, uint32_t,
                                             uint32_t, const double*, double*, uint8_t*, size_t);
int64_t narwhal_geometry_core_reencode_document_master_v1(const uint8_t*, size_t, uint32_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_document_summary_json_v1(const uint8_t*, size_t, uint8_t*, size_t);
int32_t narwhal_geometry_core_shape_summary_v1(const uint8_t*, size_t, double*);
/* Bounds only (8 doubles): [0] valid, [1..7) the summary's tight bounds, [7] highest face type; no volume. */
int32_t narwhal_geometry_core_shape_bounds_v1(const uint8_t*, size_t, double*);
int64_t narwhal_geometry_core_transform_brep_v1(const uint8_t*, size_t, const double*, uint32_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_faces_from_nurbs_v1(const uint8_t*, size_t, uint32_t, uint8_t*, size_t);
/* openNURBS brep with topology ("NHF2") as one exact OCCT shape for export; tolerance, format.
 * OURS: only pcurves may be refitted (same-parameter); surfaces and 3-D edge curves stay exact. */
/* A curve or points ("NHC1") as an exact OCCT wire / vertex / vertex compound at format. */
int64_t narwhal_geometry_core_wire_from_nhc_v1(const uint8_t*, size_t, uint32_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_brep_from_nhf2_v1(const uint8_t*, size_t, double, uint32_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_brep_description_v1(const uint8_t*, size_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_document_proxy_mesh_v1(const uint8_t*, size_t, uint32_t, uint8_t*, size_t);
/* Rebuilt source must match snapshot, and closure must reproduce frozen result. */
int32_t narwhal_geometry_core_verify_cap_v1(const uint8_t*, size_t, const uint8_t*, size_t,
                                          const uint8_t*, size_t, double);

/* Capability bit 11. Replay one persisted recipe tree (UTF-8 JSON, the document's own
 * recipe format) to exact BinTools bytes without triangulation. Caller-owned two-pass
 * output; `detail` receives a NUL-terminated message naming the refused kind.
 * Returns the required size, or -10 for a malformed / not-yet-native recipe. */
#define NARWHAL_GEOMETRY_CAPABILITY_RECIPE_REPLAY (UINT64_C(1) << 11)
#define NARWHAL_GEOMETRY_ERROR_RECIPE_REFUSED INT64_C(-10)
/* Capability bit 12. Exact BinTools -> STEP file bytes (STEPControl_AsIs, so analytic
 * faces stay analytic) in `unit` (MM CM M KM INCH FT UM MI MIL UIN), declared and assumed;
 * process-global unit statics are restored. Caller-owned two-pass output. */
#define NARWHAL_GEOMETRY_CAPABILITY_STEP_EXPORT (UINT64_C(1) << 12)
int64_t narwhal_geometry_core_verify_step_master_v1(const uint8_t*, size_t, const uint8_t*, size_t);
int64_t narwhal_geometry_core_step_export_v1(const uint8_t *brep, size_t length,
                                             const char *unit, uint8_t *output,
                                             size_t capacity);
int64_t narwhal_geometry_core_step_compound_export_v1(const uint8_t *const *inputs,
                                                      const size_t *lengths, size_t count,
                                                      const char *unit, uint8_t *output,
                                                      size_t capacity);
/* Capability bit 13. `count` exact BinTools shapes -> one IGES 5.3 file. `options`: UTF-8 JSON,
 * see README.md. Caller-owned two-pass output; a refusal is -7 with `detail` receiving
 * {"object": input index or null, "reason": text}, NUL-terminated. */
#define NARWHAL_GEOMETRY_CAPABILITY_IGES_EXPORT (UINT64_C(1) << 13)
int64_t narwhal_geometry_core_iges_export_v1(const uint8_t *const *inputs, const size_t *lengths,
                                             size_t count, const uint8_t *options,
                                             size_t options_length, uint8_t *output,
                                             size_t capacity, uint8_t *detail,
                                             size_t detail_capacity);
#define NARWHAL_GEOMETRY_REPLAY_FLAG_SUPERVISED UINT32_C(1)
/* The caller is the supervised Cap worker itself (requires SUPERVISED). */
#define NARWHAL_GEOMETRY_REPLAY_FLAG_IN_WORKER UINT32_C(2)
/* flags: SUPERVISED when the caller runs under a memory/time supervisor; exact Cap
 * closure (cap trees, tapered extrusions) is refused without it. */
int64_t narwhal_geometry_core_curve_section_v1(const uint8_t*, size_t, double*, size_t, uint64_t*, uint8_t*, size_t);
/* Exact surface/surface section: input JSON {"a": recipe, "b": recipe}; writes the UTF-8
 * JSON list of curve recipes (line/arc/nurbs) and returns its length, or a negative code
 * with a message in detail. A return above capacity wrote nothing: retry with it. */
int64_t narwhal_geometry_core_shape_section_v1(const uint8_t*, size_t, uint8_t*, size_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_split_face_v1(const uint8_t*, size_t, const uint8_t* const*, const size_t*, size_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_bevel_affected_edges_v1(const uint8_t*, size_t, uint32_t, double, const uint64_t*, size_t, uint64_t*, size_t);
int64_t narwhal_geometry_core_bevel_sections_v1(const uint8_t*, size_t, uint8_t*, size_t, uint8_t*, size_t);
/* Variable-fillet inputs: {"a": recipe, "edges": [ids]} -> JSON {"edge_targets": [...],
 * "edge_endpoints": [[[x,y,z],[x,y,z]], ...]}, aligned with edges. Two-pass, detail on refusal. */
int64_t narwhal_geometry_core_bevel_edge_targets_v1(const uint8_t*, size_t, uint8_t*, size_t, uint8_t*, size_t);
int64_t narwhal_geometry_core_recipe_replay_v1(const uint8_t *recipe_json, size_t length,
                                               uint32_t flags, uint8_t *output, size_t capacity,
                                               uint8_t *detail, size_t detail_capacity);

/* Capability bit 11 and these symbols. Replay `count` independent recipes at once on up to
 * `threads` threads (at most 8), holding at most `keep_bytes` of results. Each item is the
 * bytes the single replay returns, under its own index. An item with an operation that keeps
 * process-wide OCCT state, or over a limit, is not run: its code is DEFERRED and the caller
 * replays it alone. NULL for unusable arguments. `_item_v1` reports the byte count, or copies
 * and releases the bytes once `capacity` holds them. `_free_v1` releases the batch. */
#define NARWHAL_GEOMETRY_ERROR_REPLAY_DEFERRED INT64_C(-11)
typedef struct NarwhalRecipeReplayBatch NarwhalRecipeReplayBatch;
NarwhalRecipeReplayBatch *narwhal_geometry_core_recipe_replay_batch_v1(
    const uint8_t *const *recipes, const size_t *lengths, size_t count, uint32_t threads,
    size_t keep_bytes);
int64_t narwhal_geometry_core_recipe_replay_batch_item_v1(
    NarwhalRecipeReplayBatch *batch, size_t index, uint8_t *output, size_t capacity,
    uint8_t *detail, size_t detail_capacity);
void narwhal_geometry_core_recipe_replay_batch_free_v1(NarwhalRecipeReplayBatch *batch);

/* Resolve persisted `edge_targets` signatures on exact BinTools BRep bytes into unique
 * 1-based edge indices via `recipe_bevels::resolve_in`. `targets_json` is UTF-8 JSON
 * `{"hints": [...], "targets": [...]}`. Writes 1-based edge indices into `output`
 * (`capacity` = u64 element count); returns count on success/query, or negative status
 * (-10 for malformed/unresolvable target) with NUL-terminated message in `detail`. */
int64_t narwhal_geometry_core_resolve_edge_targets_v1(
    const uint8_t *brep, size_t brep_length,
    const uint8_t *targets_json, size_t targets_length,
    uint64_t *output, size_t capacity,
    uint8_t *detail, size_t detail_capacity);

/* Display edge -> recipe edge. For each edge of the `display` BinTools master in
 * TopExp::MapShapes order (display topology index i), writes the 1-based `edges` id of the
 * same edge in the replay of `operand_json` (the recipe a fillet/chamfer carries as 'a'),
 * matched by end vertices and curve midpoint within 1e-6; 0 = degenerated or no unique
 * match. Returns the display edge count (writing only when `capacity` holds it) or a
 * negative status with a NUL-terminated message in `detail`. */
int64_t narwhal_geometry_core_display_edge_ids_v1(
    const uint8_t *display, size_t display_length,
    const uint8_t *operand_json, size_t operand_length,
    uint64_t *output, size_t capacity,
    uint8_t *detail, size_t detail_capacity);

int64_t narwhal_geometry_core_join_exact_v1(
    const uint8_t *input, size_t length, double tolerance,
    uint8_t *output, size_t capacity);

/* Mapped exact Join: offsets delimit native input indices for each direct output
 * child. Members in each group are in input order; every input occurs once.
 * Singleton results are included here (bridge consumers omit them). A shell input
 * that would split across groups is refused. Report resets to counts=0 on error;
 * it must be disjoint from input/output. Query and write reports are identical.
 */
typedef struct NarwhalJoinReportV1 {
  uint32_t struct_size, version;
  int32_t status;
  uint32_t input_count, group_count;
  uint32_t offsets[257], members[256], closed[256];
} NarwhalJoinReportV1;
int64_t narwhal_geometry_core_join_mapped_v1(
    const uint8_t *input, size_t length, double tolerance,
    uint8_t *output, size_t capacity, NarwhalJoinReportV1 *report);
/* Verify one frozen result against its rebuilt operand group. Matching uses exact
 * canonical BinTools bytes, not a group ordinal or geometric proximity. Only
 * Free/Checked/Modified bookkeeping flags are excluded. Changed geometry, trims,
 * tolerances or topology refuse; independently ordered equivalent results may
 * conservatively refuse too. Returns 0 or a negative core error.
 */
int32_t narwhal_geometry_core_verify_join_v1(
    const uint8_t *input, size_t length, const uint8_t *target,
    size_t target_length, double tolerance);

/* Additive ABI-4 capability. This is OURS parallel-section interpolation, NOT
 * Freeform. Packed doubles: tolerance, section_count (2..4), middle_weight
 * (0.1..1), unit axial vector xyz, orthogonal unit transverse vector xyz,
 * four cubic rail poles xyz, N increasing stations (0..1, >=0.05 spacing,
 * endpoints required), N reverse flags (0/1), N quadratic sections (3 xyz poles).
 * Clamped Bezier domains are [0,1]; section weights are [1,middle_weight,1].
 * Returns required/written BinTools bytes (two-pass); no mesh is encoded.
 * -7 + reason: 1 malformed input; 2 invalid axes; 3 station order;
 * 4 nonmonotone rail; 5 section placement/error; 6 nonmonotone section net.
 * No spans may overlap. Buffer untouched on refusal/insufficient capacity.
 */
typedef struct NarwhalSweepReportV1 {
  uint32_t struct_size, version;
  int32_t status;
  uint32_t reason;
  double section_control_error_bound, min_axial_increment, min_transverse_increment;
  double projected_jacobian_lower_bound;
} NarwhalSweepReportV1;

int64_t narwhal_geometry_core_sweep1_parallel_v1(
    const double *input, size_t length, uint8_t *output, size_t capacity,
    NarwhalSweepReportV1 *report);

/* Freeform: exact local rational sections, tolerance-qualified fitted transport.
 * Input is an exact BinTools compound of rail wire then 2..4 section wires.
 * Stations contains count (native rail parameter, explicit reverse 0/1) pairs.
 * No span overlap. Two-pass caller-owned BRep output, no triangulation.
 * Refusal reasons: 1 invalid input, 2 unsupported curve class, 3 station/domain,
 * 4 closed/discontinuous/degenerate rail, 5 placement/weights,
 * 6 folding or cannot qualify, 7 fitting/section/rail error, 8 continuity, 9 topology.
 */
typedef struct NarwhalFreeformReportV1 {
  uint32_t struct_size, version;
  int32_t status;
  uint32_t reason, samples, patches, proof_cells, continuity;
  double fit_error, section_error, rail_error, law_error, min_cell_determinant;
} NarwhalFreeformReportV1;
int64_t narwhal_geometry_core_sweep1_freeform_approx_v1(
    const uint8_t *input, size_t length, const double *stations, size_t count,
    double tolerance, uint8_t *output, size_t capacity, NarwhalFreeformReportV1 *report);

/* Physical intent preparation, additive ABI-4 bit 8. Input compound as above;
 * points holds count xyz triples, reverse holds count bytes (0/1). No report/input
 * overlap. No construction/publication. Ambiguity uses document tolerance, actual
 * placement requires roundoff-scale agreement. Report parameters are native rail
 * parameters, NOT affine remappings of source parameters. Failure clears results.
 * Reasons: 1 input, 2 curve class, 3 order/endpoints, 4 degeneracy,
 * 5 placement/weights, 6 ambiguous parameter, 7 off rail, 8 resource bound.
 */
typedef struct NarwhalStationReportV1 {
  uint32_t struct_size, version;
  int32_t status;
  uint32_t reason, count, reserved;
  double first, last, parameters[4], points[4][3], max_error;
} NarwhalStationReportV1;
int32_t narwhal_geometry_core_prepare_freeform_v1(
    const uint8_t *input, size_t length, const double *points, const uint8_t *reverse,
    size_t count, double tolerance, NarwhalStationReportV1 *report);

typedef uint64_t NarwhalEditSessionHandle;

typedef struct NarwhalBrepInspectionV1 {
  uint32_t struct_size;
  uint32_t abi_version;
  uint32_t valid;
  uint32_t airtight;
  uint64_t face_count;
  uint64_t edge_count;
  uint64_t vertex_count;
  double volume;
  uint64_t plane_faces;
  uint64_t cylinder_faces;
  uint64_t cone_faces;
  uint64_t sphere_faces;
  uint64_t torus_faces;
  uint64_t bezier_faces;
  uint64_t bspline_faces;
  uint64_t revolution_faces;
  uint64_t extrusion_faces;
  uint64_t offset_faces;
  uint64_t other_faces;
} NarwhalBrepInspectionV1;

typedef struct NarwhalLocalMoveCertificateV3 {
  uint32_t struct_size;
  uint32_t abi_version;
  int32_t status;
  uint32_t refusal_reason;
  uint32_t valid;
  uint32_t airtight;
  uint32_t self_intersection_free;
  uint32_t topology_counts_preserved;
  uint32_t moved_vertex_mapping_verified;
  uint32_t mapped_incidence_preserved;
  uint32_t unchanged_geometry_preserved;
  uint32_t selected_match_count;
  uint32_t component_kind;
  uint32_t quality_scope_bits;
  uint32_t quality_checked_bits;
  uint32_t reconstructed_face_count;
  uint32_t reconstructed_bspline_face_count;
  uint32_t internal_knot_face_count;
  uint32_t verification_failure_stage;
  uint32_t verification_failure_detail;
  uint64_t face_count;
  uint64_t edge_count;
  uint64_t vertex_count;
  double volume;
  double selected_translation_error;
  double max_boundary_error;
  double max_internal_normal_jump;
  double comparison_tolerance;
  double build_tolerance;
  double sewing_tolerance;
  uint64_t plane_faces;
  uint64_t cylinder_faces;
  uint64_t cone_faces;
  uint64_t sphere_faces;
  uint64_t torus_faces;
  uint64_t bezier_faces;
  uint64_t bspline_faces;
  uint64_t revolution_faces;
  uint64_t extrusion_faces;
  uint64_t offset_faces;
  uint64_t other_faces;
} NarwhalLocalMoveCertificateV3;

uint32_t narwhal_geometry_core_abi_version(void);
uint64_t narwhal_geometry_core_capabilities(void);
int64_t narwhal_geometry_core_make_box_brep(
    double dx, double dy, double dz, uint8_t *output, size_t capacity);
int32_t narwhal_geometry_core_inspect_brep(
    const uint8_t *input, size_t input_length, NarwhalBrepInspectionV1 *output);
/* Polyhedron edits (OURS): op 0 describe, 1 rebuild at new vertex points (planes only), 2 the same with
 * bilinear four-sided faces, 3 RefitTrim face index within params[0], 4 FoldFace face index about edge
 * params[0] by params[1] degrees. report[4], BinTools at format 1..4 (0 bytes: nothing changed); refusals -7
 * with *reason (see src/polyhedron_edit.rs). */
int64_t narwhal_geometry_core_polyhedron_edit_v1(const uint8_t*, size_t, uint32_t, uint32_t, const double*, size_t, uint32_t, uint8_t*, size_t, double*, int32_t*);
int64_t narwhal_geometry_core_move_component_brep(
    const uint8_t *input, size_t input_length, uint32_t component_kind,
    uint64_t component_index, double dx, double dy, double dz,
    uint8_t *output, size_t capacity, NarwhalLocalMoveCertificateV3 *certificate);
int32_t narwhal_geometry_core_edit_session_import(
    const uint8_t *input, size_t input_length, NarwhalEditSessionHandle *output_handle);
int64_t narwhal_geometry_core_edit_session_move_mode(
    NarwhalEditSessionHandle handle, uint32_t validation_mode,
    uint32_t component_kind, uint64_t component_index,
    double dx, double dy, double dz, uint8_t *output, size_t capacity,
    NarwhalLocalMoveCertificateV3 *certificate);
int64_t narwhal_geometry_core_edit_session_move(
    NarwhalEditSessionHandle handle, uint32_t component_kind,
    uint64_t component_index, double dx, double dy, double dz,
    uint8_t *output, size_t capacity, NarwhalLocalMoveCertificateV3 *certificate);
int32_t narwhal_geometry_core_edit_session_release(NarwhalEditSessionHandle handle);

#ifdef __cplusplus
} /* extern "C" */
static_assert(sizeof(NarwhalStationReportV1) == 176, "station report ABI size changed");
static_assert(sizeof(NarwhalFreeformReportV1) == 72,
              "NarwhalFreeformReportV1 ABI size changed");
static_assert(sizeof(NarwhalSweepReportV1) == 48,
              "NarwhalSweepReportV1 ABI size changed");
static_assert(sizeof(NarwhalBrepInspectionV1) == 136,
              "NarwhalBrepInspectionV1 ABI size changed");
static_assert(sizeof(NarwhalLocalMoveCertificateV3) == 248,
              "NarwhalLocalMoveCertificateV3 ABI size changed");
#else
_Static_assert(sizeof(NarwhalStationReportV1) == 176, "station report ABI size changed");
_Static_assert(sizeof(NarwhalFreeformReportV1) == 72,
               "NarwhalFreeformReportV1 ABI size changed");
_Static_assert(sizeof(NarwhalSweepReportV1) == 48,
               "NarwhalSweepReportV1 ABI size changed");
_Static_assert(sizeof(NarwhalBrepInspectionV1) == 136,
               "NarwhalBrepInspectionV1 ABI size changed");
_Static_assert(sizeof(NarwhalLocalMoveCertificateV3) == 248,
               "NarwhalLocalMoveCertificateV3 ABI size changed");
#endif

#endif /* NARWHAL_GEOMETRY_CORE_H */
