// Native recipe replay: fillet / chamfer, face, local_move inputs and brep_data.
// Mirrors occt_backend.bevel_edges / _set_bevel_laws / face_at / _local_tolerances /
// local_subobject_signature / shape_from_brep_data call for call. Rust owns parsing,
// validation, target matching and every policy decision; this file only runs OCCT.
// Included after recipe_profiles.inc.

#include <BRepAdaptor_Curve.hxx>
#include <BRepBuilderAPI_MakeSolid.hxx>
#include <BRepBuilderAPI_Sewing.hxx>
#include <BRepExtrema_DistShapeShape.hxx>
#include <BRepFilletAPI_MakeChamfer.hxx>
#include <BRepFilletAPI_MakeFillet.hxx>
#include <ChFiDS_SecHArray1.hxx>
#include <ElCLib.hxx>
#include <gp_Circ.hxx>
#include <Bnd_Box.hxx>
#include <GeomConvert_CurveToAnaCurve.hxx>
#include <Geom_BSplineSurface.hxx>
#include <Geom_TrimmedCurve.hxx>
#include <Precision.hxx>
#include <ShapeFix_Face.hxx>
#include <ShapeFix_Solid.hxx>
#include <TColStd_Array2OfReal.hxx>
#include <TColgp_Array2OfPnt.hxx>
#include <TopoDS_Shell.hxx>
#include <gp_Pln.hxx>

#include <cinttypes>
#include <cstdio>

namespace {

using BevelMap = NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher>;

// Variable-length results (signatures, top-shape bytes) wait here for a copy call.
thread_local std::string g_bevel_text;

bool bevel_kind(const std::uint32_t kind, TopAbs_ShapeEnum& type) {
  switch (kind) {
    case 1: type = TopAbs_FACE; return true;
    case 2: type = TopAbs_EDGE; return true;
    case 3: type = TopAbs_VERTEX; return true;
    default: return false;
  }
}

const TopoDS_Shape& bevel_top(const RecipeReplay& replay) {
  if (replay.stack.empty()) {
    throw std::invalid_argument("no operand shape");
  }
  return replay.stack.back();
}

// occt_backend._face_type_name
std::string bevel_surface_name(const TopoDS_Face& face) {
  try {
    switch (BRepAdaptor_Surface(face).GetType()) {
      case GeomAbs_Plane: return "PLANE";
      case GeomAbs_Cylinder: return "CYLINDER";
      case GeomAbs_Cone: return "CONE";
      case GeomAbs_Sphere: return "SPHERE";
      case GeomAbs_Torus: return "TORUS";
      case GeomAbs_BezierSurface: return "BEZIERSURFACE";
      case GeomAbs_BSplineSurface: return "BSPLINESURFACE";
      case GeomAbs_SurfaceOfRevolution: return "SURFACEOFREVOLUTION";
      case GeomAbs_SurfaceOfExtrusion: return "SURFACEOFEXTRUSION";
      case GeomAbs_OffsetSurface: return "OFFSETSURFACE";
      default: return "OTHERSURFACE";
    }
  } catch (...) {
    return "not a plane";
  }
}

const char* bevel_curve_name(const GeomAbs_CurveType type) {
  switch (type) {
    case GeomAbs_Line: return "LINE";
    case GeomAbs_Circle: return "CIRCLE";
    case GeomAbs_Ellipse: return "ELLIPSE";
    case GeomAbs_Hyperbola: return "HYPERBOLA";
    case GeomAbs_Parabola: return "PARABOLA";
    case GeomAbs_BezierCurve: return "BEZIERCURVE";
    case GeomAbs_BSplineCurve: return "BSPLINECURVE";
    case GeomAbs_OffsetCurve: return "OFFSETCURVE";
    default: return "OTHERCURVE";
  }
}

// occt_backend._local_curve_type. The result handle and new range are separate locals,
// exactly as the Python binding passes them by value.
std::string bevel_curve_type(const TopoDS_Edge& edge) {
  if (BRep_Tool::Degenerated(edge)) {
    return "DEGENERATED";
  }
  const BRepAdaptor_Curve adaptor(edge);
  const GeomAbs_CurveType type = adaptor.GetType();
  if (type != GeomAbs_BSplineCurve) {
    return bevel_curve_name(type);
  }
  const double first = adaptor.FirstParameter();
  const double last = adaptor.LastParameter();
  double range_first = first;
  double range_last = last;
  const Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, range_first, range_last);
  if (curve.IsNull()) {
    return "BSPLINECURVE";
  }
  const Handle(Geom_TrimmedCurve) trimmed = new Geom_TrimmedCurve(curve, first, last);
  const std::pair<GeomAbs_CurveType, const char*> targets[] = {
      {GeomAbs_Circle, "CIRCLE"}, {GeomAbs_Ellipse, "ELLIPSE"}, {GeomAbs_Line, "LINE"}};
  for (const auto& [target, name] : targets) {
    GeomConvert_CurveToAnaCurve converter(trimmed);
    converter.SetTarget(target);
    bool converted = false;
    try {
      Handle(Geom_Curve) result = trimmed;
      double new_first = first;
      double new_last = last;
      converted = converter.ConvertToAnalytical(Precision::PConfusion(), result, first, last,
                                                new_first, new_last);
    } catch (...) {
      converted = false;
    }
    if (converted && converter.Gap() <= Precision::PConfusion()) {
      return name;
    }
  }
  return "BSPLINECURVE";
}

bool bevel_elementary(const TopoDS_Shape& shape) {
  for (TopExp_Explorer faces(shape, TopAbs_FACE); faces.More(); faces.Next()) {
    switch (BRepAdaptor_Surface(TopoDS::Face(faces.Current())).GetType()) {
      case GeomAbs_Plane:
      case GeomAbs_Cylinder:
      case GeomAbs_Cone:
      case GeomAbs_Sphere:
      case GeomAbs_Torus:
        break;
      default:
        return false;
    }
  }
  return true;
}

// occt_backend.tight_bbox (serial) with _exact_bounds for non-elementary faces.
void bevel_tight_bbox(const TopoDS_Shape& shape, double lo[3], double hi[3]) {
  Bnd_Box box;
  box.SetGap(0.0);
  BRepBndLib::AddOptimal(shape, box, false, false);
  const gp_Pnt a = box.CornerMin();
  const gp_Pnt b = box.CornerMax();
  lo[0] = a.X(); lo[1] = a.Y(); lo[2] = a.Z();
  hi[0] = b.X(); hi[1] = b.Y(); hi[2] = b.Z();
  if (bevel_elementary(shape)) {
    return;
  }
  const double est_lo[3] = {lo[0], lo[1], lo[2]};
  const double est_hi[3] = {hi[0], hi[1], hi[2]};
  double span = est_hi[0] - est_lo[0];
  for (int ax = 1; ax < 3; ++ax) {
    span = std::max(span, est_hi[ax] - est_lo[ax]);
  }
  span += 1.0;
  double mid[3];
  for (int ax = 0; ax < 3; ++ax) {
    mid[ax] = (est_lo[ax] + est_hi[ax]) / 2.0;
  }
  for (int ax = 0; ax < 3; ++ax) {
    for (const double sign : {-1.0, 1.0}) {
      const double base = (sign < 0 ? est_lo : est_hi)[ax] + sign * span;
      double origin[3] = {mid[0], mid[1], mid[2]};
      origin[ax] = base;
      double normal[3] = {0.0, 0.0, 0.0};
      normal[ax] = 1.0;
      const TopoDS_Face face =
          BRepBuilderAPI_MakeFace(gp_Pln(gp_Pnt(origin[0], origin[1], origin[2]),
                                         gp_Dir(normal[0], normal[1], normal[2])),
                                  -4 * span, 4 * span, -4 * span, 4 * span)
              .Face();
      BRepExtrema_DistShapeShape ext(shape, face);
      if (!ext.IsDone()) {
        ext.Perform();
      }
      if (!ext.IsDone()) {
        continue;
      }
      if (sign < 0) {
        lo[ax] = base + ext.Value();
      } else {
        hi[ax] = base - ext.Value();
      }
    }
  }
}

void bevel_hex(std::string& out, const double value) {
  std::uint64_t bits = 0;
  std::memcpy(&bits, &value, sizeof bits);
  char buffer[20];
  std::snprintf(buffer, sizeof buffer, "%016" PRIx64, bits);
  out += buffer;
}

void bevel_list(std::string& out, const std::vector<std::string>& names) {
  for (std::size_t i = 0; i < names.size(); ++i) {
    if (i) out += ',';
    out += names[i];
  }
}

// occt_backend._local_edge_vertices: unique vertex positions in first-seen order.
std::vector<int> bevel_edge_vertices(const TopoDS_Shape& edge, const BevelMap& vertices) {
  std::vector<int> result;
  for (TopExp_Explorer explorer(edge, TopAbs_VERTEX); explorer.More(); explorer.Next()) {
    const int index = vertices.FindIndex(explorer.Current());
    if (index == 0) {
      throw std::invalid_argument("an edge vertex is outside the solid");
    }
    if (std::find(result.begin(), result.end(), index) == result.end()) {
      result.push_back(index);
    }
  }
  return result;
}

bool bevel_face_has_edge(const TopoDS_Shape& face, const std::vector<TopoDS_Shape>& edges) {
  for (TopExp_Explorer explorer(face, TopAbs_EDGE); explorer.More(); explorer.Next()) {
    for (const TopoDS_Shape& edge : edges) {
      if (explorer.Current().IsSame(edge)) {
        return true;
      }
    }
  }
  return false;
}

// One line per part: type \t measure \t centroid(3) \t bounds(6) [legacy measure, centroid(3)]
// \t adjacency fields; the legacy four only on a face that measured differently before #404.
// occt_backend.local_subobject_signature without the Rust-side sorting and matching.
std::string bevel_signatures(const TopoDS_Shape& shape, const std::uint32_t kind) {
  BevelMap faces, edges, vertices;
  TopExp::MapShapes(shape, TopAbs_FACE, faces);
  TopExp::MapShapes(shape, TopAbs_EDGE, edges);
  TopExp::MapShapes(shape, TopAbs_VERTEX, vertices);
  std::vector<std::string> face_names, edge_names;
  for (int i = 1; i <= faces.Extent(); ++i) {
    face_names.push_back(bevel_surface_name(TopoDS::Face(faces.FindKey(i))));
  }
  for (int i = 1; i <= edges.Extent(); ++i) {
    edge_names.push_back(bevel_curve_type(TopoDS::Edge(edges.FindKey(i))));
  }
  std::vector<std::vector<int>> edge_vertices;
  for (int i = 1; i <= edges.Extent(); ++i) {
    edge_vertices.push_back(bevel_edge_vertices(edges.FindKey(i), vertices));
  }
  const BevelMap& parts = kind == 1 ? faces : kind == 2 ? edges : vertices;
  std::string out;
  for (int position = 1; position <= parts.Extent(); ++position) {
    const TopoDS_Shape& part = parts.FindKey(position);
    double measure = 0.0;
    double centroid[3];
    double lo[3], hi[3];
    GProp_GProps legacy;
    bool has_legacy = false;
    if (kind == 3) {
      const gp_Pnt p = BRep_Tool::Pnt(TopoDS::Vertex(part));
      centroid[0] = p.X(); centroid[1] = p.Y(); centroid[2] = p.Z();
      for (int i = 0; i < 3; ++i) lo[i] = hi[i] = centroid[i];
      out += "VERTEX";
    } else {
      GProp_GProps props;
      if (kind == 2) {
        BRepGProp::LinearProperties(part, props);
      } else {
        span_safe_surface(part, props, 1e-10);
        has_legacy = legacy_surface_fingerprint(part, legacy, 1e-10);
      }
      const gp_Pnt center = props.CentreOfMass();
      measure = props.Mass();
      centroid[0] = center.X(); centroid[1] = center.Y(); centroid[2] = center.Z();
      bevel_tight_bbox(part, lo, hi);
      out += kind == 1 ? face_names[position - 1] : edge_names[position - 1];
    }
    out += '\t';
    bevel_hex(out, measure);
    for (const double v : centroid) { out += ' '; bevel_hex(out, v); }
    for (const double v : lo) { out += ' '; bevel_hex(out, v); }
    for (const double v : hi) { out += ' '; bevel_hex(out, v); }
    if (has_legacy) {
      // Four more numbers: the pre-#404 measure and centroid a persisted target may hold.
      const gp_Pnt c = legacy.CentreOfMass();
      for (const double v : {legacy.Mass(), c.X(), c.Y(), c.Z()}) { out += ' '; bevel_hex(out, v); }
    }
    out += '\t';
    if (kind == 1) {
      std::vector<TopoDS_Shape> seen;
      std::vector<std::string> types;
      int degenerated = 0;
      for (TopExp_Explorer explorer(part, TopAbs_EDGE); explorer.More(); explorer.Next()) {
        const TopoDS_Edge edge = TopoDS::Edge(explorer.Current());
        if (std::any_of(seen.begin(), seen.end(),
                        [&](const TopoDS_Shape& old) { return old.IsSame(edge); })) {
          continue;
        }
        seen.push_back(edge);
        if (BRep_Tool::Degenerated(edge)) {
          ++degenerated;
        } else {
          types.push_back(bevel_curve_type(edge));
        }
      }
      bevel_list(out, types);
      out += '\t' + std::to_string(degenerated);
    } else if (kind == 2) {
      std::vector<std::string> adjacent;
      const std::vector<TopoDS_Shape> self{part};
      for (int f = 1; f <= faces.Extent(); ++f) {
        if (bevel_face_has_edge(faces.FindKey(f), self)) {
          adjacent.push_back(face_names[f - 1]);
        }
      }
      bevel_list(out, adjacent);
      out += '\t';
      const std::vector<int>& ends = edge_vertices[position - 1];
      for (std::size_t k = 0; k < ends.size(); ++k) {
        int valence = 0;
        for (const std::vector<int>& other : edge_vertices) {
          valence += std::find(other.begin(), other.end(), ends[k]) != other.end();
        }
        if (k) out += ',';
        out += std::to_string(valence);
      }
    } else {
      std::vector<TopoDS_Shape> incident;
      std::vector<std::string> types;
      for (int e = 1; e <= edges.Extent(); ++e) {
        const std::vector<int>& ends = edge_vertices[e - 1];
        if (std::find(ends.begin(), ends.end(), position) != ends.end()) {
          incident.push_back(edges.FindKey(e));
          types.push_back(edge_names[e - 1]);
        }
      }
      std::vector<std::string> adjacent;
      for (int f = 1; f <= faces.Extent(); ++f) {
        if (bevel_face_has_edge(faces.FindKey(f), incident)) {
          adjacent.push_back(face_names[f - 1]);
        }
      }
      bevel_list(out, types);
      out += '\t';
      bevel_list(out, adjacent);
      out += '\t' + std::to_string(incident.size());
    }
    out += '\n';
  }
  return out;
}

TopoDS_Edge bevel_edge(const BevelMap& edges, const std::uint64_t index) {
  if (index < 1 || index > static_cast<std::uint64_t>(edges.Extent())) {
    throw std::invalid_argument("edge index out of range");
  }
  return TopoDS::Edge(edges.FindKey(static_cast<int>(index)));
}

struct BrepDataBuild {
  explicit BrepDataBuild(const double tolerance) : sew(tolerance), tolerance(tolerance) {}
  std::vector<TopoDS_Edge> edges;
  BRep_Builder builder;
  BRepBuilderAPI_Sewing sew;
  double tolerance;
  std::size_t faces = 0;
};

template <typename Operation>
std::int32_t bevel_guard(Operation&& operation) noexcept {
  try {
    return operation();
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (const std::invalid_argument&) {
    return kMalformedBrep;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

}  // namespace

// Number of unique faces (1), edges (2) or vertices (3) of the top shape.
extern "C" std::int32_t narwhal_occt_adapter_replay_part_count(
    void* const context, const std::uint32_t kind, std::size_t* const count) noexcept {
  TopAbs_ShapeEnum type;
  if (count == nullptr || !bevel_kind(kind, type)) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    *count = replay_count(bevel_top(replay), type);
    return kOk;
  });
}

// occt_backend.face_at: replace the top shape with its index-th (1-based) unique face.
extern "C" std::int32_t narwhal_occt_adapter_replay_face_at(void* const context,
                                                            const std::uint64_t index) noexcept {
  return replay_guard(context, [&](RecipeReplay& replay) {
    BevelMap faces;
    TopExp::MapShapes(bevel_top(replay), TopAbs_FACE, faces);
    if (index < 1 || index > static_cast<std::uint64_t>(faces.Extent())) {
      return kInvalidArgument;
    }
    replay.stack.back() = TopoDS::Face(faces.FindKey(static_cast<int>(index)));
    return kOk;
  });
}

// _local_tolerances inputs: tight bbox lo(3) hi(3), max vertex/edge/face tolerance,
// Precision::Confusion, Precision::PConfusion.
extern "C" std::int32_t narwhal_occt_adapter_replay_tolerance_inputs(void* const context,
                                                                     double* const out) noexcept {
  if (out == nullptr) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Shape& shape = bevel_top(replay);
    bevel_tight_bbox(shape, out, out + 3);
    out[6] = BRep_Tool::MaxTolerance(shape, TopAbs_VERTEX);
    out[7] = BRep_Tool::MaxTolerance(shape, TopAbs_EDGE);
    out[8] = BRep_Tool::MaxTolerance(shape, TopAbs_FACE);
    out[9] = Precision::Confusion();
    out[10] = Precision::PConfusion();
    return kOk;
  });
}

// Signatures of every unique part of `kind`; size in *required, text kept for take_text.
extern "C" std::int32_t narwhal_occt_adapter_replay_signatures(
    void* const context, const std::uint32_t kind, std::size_t* const required) noexcept {
  TopAbs_ShapeEnum type;
  if (required == nullptr || !bevel_kind(kind, type)) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    g_bevel_text = bevel_signatures(bevel_top(replay), kind);
    *required = g_bevel_text.size();
    return kOk;
  });
}

// BinTools bytes of the top shape (no triangulation); size in *required.
extern "C" std::int32_t narwhal_occt_adapter_replay_bevel_take_bytes(
    void* const context, std::size_t* const required) noexcept {
  if (required == nullptr) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    g_bevel_text = serialize_shape(bevel_top(replay));
    *required = g_bevel_text.size();
    return kOk;
  });
}

extern "C" std::int32_t narwhal_occt_adapter_replay_take_text(std::uint8_t* const output,
                                                              const std::size_t capacity) noexcept {
  if (capacity != g_bevel_text.size() || (capacity != 0 && output == nullptr)) {
    return kInvalidArgument;
  }
  if (capacity != 0) std::memcpy(output, g_bevel_text.data(), capacity);
  g_bevel_text.clear();
  g_bevel_text.shrink_to_fit();
  return kOk;
}

extern "C" std::int32_t narwhal_occt_adapter_replay_bevel_pop(void* const context) noexcept {
  return replay_guard(context, [&](RecipeReplay& replay) {
    (void)pop_shape(replay);
    return kOk;
  });
}

// occt_backend.bevel_edge_endpoints for one edge: out = first(3), last(3); *usable = 0
// for a degenerated edge or a missing vertex.
extern "C" std::int32_t narwhal_occt_adapter_replay_edge_ends(
    void* const context, const std::uint64_t index, double* const out,
    std::uint32_t* const usable) noexcept {
  if (out == nullptr || usable == nullptr) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    BevelMap edges;
    TopExp::MapShapes(bevel_top(replay), TopAbs_EDGE, edges);
    const TopoDS_Edge edge = bevel_edge(edges, index);
    const TopoDS_Vertex first = TopExp::FirstVertex(edge, true);
    const TopoDS_Vertex last = TopExp::LastVertex(edge, true);
    *usable = !(BRep_Tool::Degenerated(edge) || first.IsNull() || last.IsNull());
    if (*usable) {
      const gp_Pnt a = BRep_Tool::Pnt(first);
      const gp_Pnt b = BRep_Tool::Pnt(last);
      out[0] = a.X(); out[1] = a.Y(); out[2] = a.Z();
      out[3] = b.X(); out[4] = b.Y(); out[5] = b.Z();
    }
    return kOk;
  });
}

// _set_bevel_laws' contour queries: Add(edge) for every chosen edge, then per chosen edge
// out[9k..] = contour, state (0 ok, 1 null/same ends, 2 not queried, 3 query threw),
// NbEdges, first(3), last(3).
extern "C" std::int32_t narwhal_occt_adapter_replay_bevel_contours(
    void* const context, const std::uint64_t* const chosen, const std::size_t count,
    double* const out) noexcept {
  if (chosen == nullptr || out == nullptr || count == 0) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Shape& shape = bevel_top(replay);
    BevelMap edges;
    TopExp::MapShapes(shape, TopAbs_EDGE, edges);
    BRepFilletAPI_MakeFillet mk(shape);
    for (std::size_t k = 0; k < count; ++k) mk.Add(bevel_edge(edges, chosen[k]));
    for (std::size_t k = 0; k < count; ++k) {
      double* row = out + 9 * k;
      std::fill(row, row + 9, 0.0);
      const int contour = mk.Contour(bevel_edge(edges, chosen[k]));
      row[0] = contour;
      row[1] = 2;
      if (contour <= 0) continue;
      try {
        const TopoDS_Vertex first = mk.FirstVertex(contour);
        const TopoDS_Vertex last = mk.LastVertex(contour);
        if (first.IsNull() || last.IsNull() || first.IsSame(last)) {
          row[1] = 1;
          continue;
        }
        const gp_Pnt c = BRep_Tool::Pnt(first);
        const gp_Pnt d = BRep_Tool::Pnt(last);
        row[3] = c.X(); row[4] = c.Y(); row[5] = c.Z();
        row[6] = d.X(); row[7] = d.Y(); row[8] = d.Z();
        row[2] = mk.NbEdges(contour);
        row[1] = 0;
      } catch (...) {
        row[1] = 3;
      }
    }
    return kOk;
  });
}

// OURS: TrimAndJoin=No leaves the input solid untouched and extracts only the exact
// newly generated bevel and corner faces into a valid TopoDS_Compound, kept trimmed
// to the corner intersections rather than extended to untrimmed surfaces.
template <typename Maker>
bool extract_untrimmed_bevel_faces(
    const TopoDS_Shape& shape, Maker& mk, const BevelMap& edges,
    const std::uint64_t* const chosen, const std::size_t count,
    const TopoDS_Shape& result, TopoDS_Compound& out) {
  BevelMap kept_or_mod;
  BevelMap orig_faces;
  TopExp::MapShapes(shape, TopAbs_FACE, orig_faces);
  for (int idx = 1; idx <= orig_faces.Extent(); ++idx) {
    const TopoDS_Face f = TopoDS::Face(orig_faces.FindKey(idx));
    kept_or_mod.Add(f);
    for (TopTools_ListOfShape::Iterator it(mk.Modified(f)); it.More(); it.Next()) {
      for (TopExp_Explorer mexp(it.Value(), TopAbs_FACE); mexp.More(); mexp.Next()) {
        kept_or_mod.Add(TopoDS::Face(mexp.Current()));
      }
    }
  }
  BevelMap new_faces;
  for (std::size_t k = 0; k < count; ++k) {
    for (TopTools_ListOfShape::Iterator it(mk.Generated(bevel_edge(edges, chosen[k])));
         it.More(); it.Next()) {
      for (TopExp_Explorer gexp(it.Value(), TopAbs_FACE); gexp.More(); gexp.Next()) {
        new_faces.Add(TopoDS::Face(gexp.Current()));
      }
    }
  }
  for (TopExp_Explorer rexp(result, TopAbs_FACE); rexp.More(); rexp.Next()) {
    const TopoDS_Face rf = TopoDS::Face(rexp.Current());
    if (!kept_or_mod.Contains(rf)) {
      new_faces.Add(rf);
    }
  }
  if (new_faces.Extent() == 0) {
    return false;
  }
  BRep_Builder builder;
  builder.MakeCompound(out);
  for (int idx = 1; idx <= new_faces.Extent(); ++idx) {
    builder.Add(out, TopoDS::Face(new_faces.FindKey(idx)));
  }
  return replay_valid(out);
}

// occt_backend.bevel_affected_edges: every source edge (1-based, TopExp::MapShapes order)
// OCCT puts in the bevel contours of the `count` chosen edges at constant `size`. Writes the
// sorted, unique ids to `out` when `capacity` allows; *required is always the id count.
extern "C" std::int32_t narwhal_occt_adapter_bevel_affected_edges(
    const std::uint8_t* const data, const std::size_t length, const std::uint32_t chamfer,
    const double size, const std::uint64_t* const chosen, const std::size_t count,
    std::uint64_t* const out, const std::size_t capacity, std::size_t* const required) noexcept {
  if (data == nullptr || required == nullptr || chamfer > 1 || (count != 0 && chosen == nullptr) ||
      (capacity != 0 && out == nullptr) || !(size > 0.0) || !std::isfinite(size)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  return bevel_guard([&]() -> std::int32_t {
    BevelMap edges;
    TopExp::MapShapes(shape, TopAbs_EDGE, edges);
    for (std::size_t k = 0; k < count; ++k) {
      if (chosen[k] < 1 || chosen[k] > static_cast<std::uint64_t>(edges.Extent())) {
        return kInvalidArgument;
      }
    }
    std::vector<std::uint64_t> affected;
    auto collect = [&](auto& mk) -> std::int32_t {
      for (std::size_t k = 0; k < count; ++k) mk.Add(size, bevel_edge(edges, chosen[k]));
      for (int contour = 1; contour <= mk.NbContours(); ++contour) {
        for (int position = 1; position <= mk.NbEdges(contour); ++position) {
          const int index = edges.FindIndex(mk.Edge(contour, position));
          if (index <= 0) return kKernelFailure;  // a contour edge outside the source solid
          affected.push_back(static_cast<std::uint64_t>(index));
        }
      }
      return kOk;
    };
    std::int32_t status;
    if (chamfer == 1) {
      BRepFilletAPI_MakeChamfer mk(shape);
      status = collect(mk);
    } else {
      BRepFilletAPI_MakeFillet mk(shape);
      status = collect(mk);
    }
    if (status != kOk) return status;
    std::sort(affected.begin(), affected.end());
    affected.erase(std::unique(affected.begin(), affected.end()), affected.end());
    *required = affected.size();
    if (capacity >= affected.size()) std::copy(affected.begin(), affected.end(), out);
    return kOk;
  });
}

// occt_backend.bevel_edge_sections: Add(edge) per chosen edge, SetRadius(laws[2k], laws[2k+1])
// on its contour (oriented by Rust), then Simulate -- never Build -- and read OCCT's two
// endpoint sections at Lower() then Upper(). Per chosen edge, out[37k] = state (0 ok, 1 no
// contour, 2 not exactly one fillet surface, 3 fewer than two sections, 4 a section is not a
// usable circle), then two records of 18: center, xaxis, yaxis, normal (3 each), radius,
// start, end, grip point (the arc midpoint, 3).
extern "C" std::int32_t narwhal_occt_adapter_replay_bevel_sections(
    void* const context, const std::uint64_t* const chosen, const std::size_t count,
    const double* const laws, double* const out) noexcept {
  if (chosen == nullptr || laws == nullptr || out == nullptr || count == 0) {
    return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Shape& shape = bevel_top(replay);
    BevelMap edges;
    TopExp::MapShapes(shape, TopAbs_EDGE, edges);
    BRepFilletAPI_MakeFillet mk(shape);
    for (std::size_t k = 0; k < count; ++k) mk.Add(bevel_edge(edges, chosen[k]));
    for (std::size_t k = 0; k < count; ++k) {
      const int contour = mk.Contour(bevel_edge(edges, chosen[k]));
      if (contour <= 0) continue;
      const double r0 = laws[2 * k];
      const double r1 = laws[2 * k + 1];
      if (r0 == r1) {
        mk.SetRadius(r0, contour, 1);
      } else {
        mk.SetRadius(r0, r1, contour, 1);
      }
    }
    for (std::size_t k = 0; k < count; ++k) {
      double* row = out + 37 * k;
      std::fill(row, row + 37, 0.0);
      const int contour = mk.Contour(bevel_edge(edges, chosen[k]));
      if (contour <= 0) {
        row[0] = 1;
        continue;
      }
      mk.Simulate(contour);
      if (mk.NbSurf(contour) != 1) {
        row[0] = 2;
        continue;
      }
      const Handle(ChFiDS_SecHArray1) sections = mk.Sect(contour, 1);
      if (sections.IsNull() || sections->Length() < 2) {
        row[0] = 3;
        continue;
      }
      const int positions[2] = {sections->Lower(), sections->Upper()};
      for (int j = 0; j < 2; ++j) {
        gp_Circ circle;
        double start = 0.0, end = 0.0;
        sections->Value(positions[j]).Get(circle, start, end);
        double* rec = row + 1 + 18 * j;
        const gp_Ax2& axis = circle.Position();
        const gp_XYZ parts[4] = {axis.Location().XYZ(), axis.XDirection().XYZ(),
                                 axis.YDirection().XYZ(), axis.Direction().XYZ()};
        for (int q = 0; q < 4; ++q) {
          rec[3 * q] = parts[q].X(); rec[3 * q + 1] = parts[q].Y(); rec[3 * q + 2] = parts[q].Z();
        }
        rec[12] = circle.Radius();
        rec[13] = start;
        rec[14] = end;
        const gp_Pnt grip = ElCLib::Value((start + end) / 2, circle);
        rec[15] = grip.X(); rec[16] = grip.Y(); rec[17] = grip.Z();
      }
    }
    return kOk;
  });
}

// occt_backend.bevel_edges. laws == null: Add(size, edge) per chosen edge. Otherwise
// Add(edge) per chosen edge, then per chosen edge SetRadius on its contour (a chamfer: Add(laws[2k], edge))
// with laws[2k], laws[2k+1] (already oriented by Rust). trim_and_join == 0 extracts
// only the exact newly generated bevel/corner faces as a TopoDS_Compound. Replaces the
// top shape.
extern "C" std::int32_t narwhal_occt_adapter_replay_bevel(
    void* const context, const std::uint32_t chamfer, const double size,
    const std::uint64_t* const chosen, const std::size_t count, const double* const laws,
    const std::uint32_t trim_and_join) noexcept {
  if (chosen == nullptr || count == 0 || chamfer > 1 || trim_and_join > 1) {
    return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Shape shape = bevel_top(replay);
    BevelMap edges;
    TopExp::MapShapes(shape, TopAbs_EDGE, edges);
    TopoDS_Shape result;
    if (chamfer == 1) {
      BRepFilletAPI_MakeChamfer mk(shape);
      // one distance per edge (laws[2k] == laws[2k + 1], checked in Rust), else `size`
      for (std::size_t k = 0; k < count; ++k)
        mk.Add(laws != nullptr ? laws[2 * k] : size, bevel_edge(edges, chosen[k]));
      mk.Build();
      if (!mk.IsDone()) return kKernelFailure;
      result = mk.Shape();
      if (trim_and_join == 0) {
        TopoDS_Compound comp;
        if (!extract_untrimmed_bevel_faces(shape, mk, edges, chosen, count, result, comp)) {
          return kKernelFailure;
        }
        replay.stack.back() = comp;
        return kOk;
      }
      result = canonical_walked(shape, result);
    } else {
      BRepFilletAPI_MakeFillet mk(shape);
      if (laws == nullptr) {
        for (std::size_t k = 0; k < count; ++k) mk.Add(size, bevel_edge(edges, chosen[k]));
      } else {
        for (std::size_t k = 0; k < count; ++k) mk.Add(bevel_edge(edges, chosen[k]));
        for (std::size_t k = 0; k < count; ++k) {
          const int contour = mk.Contour(bevel_edge(edges, chosen[k]));
          if (contour <= 0) return kKernelFailure;
          const double r0 = laws[2 * k];
          const double r1 = laws[2 * k + 1];
          if (r0 == r1) {
            mk.SetRadius(r0, contour, 1);
          } else {
            mk.SetRadius(r0, r1, contour, 1);
          }
        }
      }
      mk.Build();
      if (!mk.IsDone()) return kKernelFailure;
      result = mk.Shape();
      if (trim_and_join == 0) {
        TopoDS_Compound comp;
        if (!extract_untrimmed_bevel_faces(shape, mk, edges, chosen, count, result, comp)) {
          return kKernelFailure;
        }
        replay.stack.back() = comp;
        return kOk;
      }
      // Walked blends on their analytic surfaces (canonical_walked.inc), at the
      // constant radii asked for.
      std::vector<double> radii;
      if (laws == nullptr) {
        radii.push_back(size);
      } else {
        for (std::size_t k = 0; k < count; ++k) {
          if (laws[2 * k] == laws[2 * k + 1]) radii.push_back(laws[2 * k]);
        }
      }
      result = canonical_walked(shape, result, radii);
    }
    // A built but invalid or open result is a named refusal, not a kernel failure.
    if (!replay_valid(result) || !replay_airtight(result)) {
      return kPolicyRefused;
    }
    replay.stack.back() = result;
    return kOk;
  });
}

// occt_backend.shape_from_brep_data, step by step.
extern "C" void* narwhal_occt_adapter_brep_data_new(const double sew_tolerance) noexcept {
  try {
    return new BrepDataBuild(sew_tolerance);
  } catch (...) {
    return nullptr;
  }
}

extern "C" void narwhal_occt_adapter_brep_data_free(void* const build) noexcept {
  delete static_cast<BrepDataBuild*>(build);
}

// One shared edge: BRepBuilderAPI_MakeEdge(Geom_BSplineCurve(poles, weights, knots, mults)).
extern "C" std::int32_t narwhal_occt_adapter_brep_data_edge(
    void* const build, const double* const poles, const double* const weights,
    const std::size_t pole_count, const double* const knots, const std::int32_t* const mults,
    const std::size_t knot_count, const std::int32_t degree) noexcept {
  if (build == nullptr || poles == nullptr || weights == nullptr || pole_count == 0 ||
      knots == nullptr || mults == nullptr || knot_count == 0) {
    return kInvalidArgument;
  }
  return bevel_guard([&] {
    BrepDataBuild& data = *static_cast<BrepDataBuild*>(build);
    const int n = static_cast<int>(pole_count);
    const int nk = static_cast<int>(knot_count);
    TColgp_Array1OfPnt pa(1, n);
    TColStd_Array1OfReal wa(1, n);
    for (int i = 0; i < n; ++i) {
      pa.SetValue(i + 1, gp_Pnt(poles[3 * i], poles[3 * i + 1], poles[3 * i + 2]));
      wa.SetValue(i + 1, weights[i]);
    }
    TColStd_Array1OfReal ka(1, nk);
    TColStd_Array1OfInteger ma(1, nk);
    for (int i = 0; i < nk; ++i) {
      ka.SetValue(i + 1, knots[i]);
      ma.SetValue(i + 1, mults[i]);
    }
    const Handle(Geom_BSplineCurve) curve = new Geom_BSplineCurve(pa, wa, ka, ma, degree, false);
    data.edges.push_back(BRepBuilderAPI_MakeEdge(curve).Edge());
    return kOk;
  });
}

// One face: its B-spline surface (recognised within analytic_tolerance), bounded by loops
// of shared edges. trims = (edge index, reversed) pairs of non-singular trims; loop_sizes
// counts trims per loop; loop_outer flags outer loops.
extern "C" std::int32_t narwhal_occt_adapter_brep_data_face(
    void* const build, const double* const poles, const double* const weights,
    const std::size_t cu, const std::size_t cv, const double* const knots_u,
    const std::int32_t* const mults_u, const std::size_t nku, const double* const knots_v,
    const std::int32_t* const mults_v, const std::size_t nkv, const std::int32_t degree_u,
    const std::int32_t degree_v, const double analytic_tolerance,
    const std::uint64_t* const trims, const std::size_t* const loop_sizes,
    const std::uint32_t* const loop_outer, const std::size_t loop_count,
    const std::uint32_t reversed) noexcept {
  if (build == nullptr || poles == nullptr || weights == nullptr || cu == 0 || cv == 0 ||
      knots_u == nullptr || mults_u == nullptr || knots_v == nullptr || mults_v == nullptr ||
      nku == 0 || nkv == 0 || (loop_count != 0 && (loop_sizes == nullptr || loop_outer == nullptr))) {
    return kInvalidArgument;
  }
  return bevel_guard([&] {
    BrepDataBuild& data = *static_cast<BrepDataBuild*>(build);
    const int nu = static_cast<int>(cu);
    const int nv = static_cast<int>(cv);
    TColgp_Array2OfPnt pa(1, nu, 1, nv);
    TColStd_Array2OfReal wa(1, nu, 1, nv);
    for (int i = 0; i < nu; ++i) {
      for (int j = 0; j < nv; ++j) {
        const std::size_t at = static_cast<std::size_t>(i) * cv + static_cast<std::size_t>(j);
        pa.SetValue(i + 1, j + 1, gp_Pnt(poles[3 * at], poles[3 * at + 1], poles[3 * at + 2]));
        wa.SetValue(i + 1, j + 1, weights[at]);
      }
    }
    TColStd_Array1OfReal ku(1, static_cast<int>(nku));
    TColStd_Array1OfInteger mu(1, static_cast<int>(nku));
    for (std::size_t i = 0; i < nku; ++i) {
      ku.SetValue(static_cast<int>(i) + 1, knots_u[i]);
      mu.SetValue(static_cast<int>(i) + 1, mults_u[i]);
    }
    TColStd_Array1OfReal kv(1, static_cast<int>(nkv));
    TColStd_Array1OfInteger mv(1, static_cast<int>(nkv));
    for (std::size_t i = 0; i < nkv; ++i) {
      kv.SetValue(static_cast<int>(i) + 1, knots_v[i]);
      mv.SetValue(static_cast<int>(i) + 1, mults_v[i]);
    }
    const Handle(Geom_BSplineSurface) bs =
        new Geom_BSplineSurface(pa, wa, ku, kv, mu, mv, degree_u, degree_v, false, false);
    // occt_backend._recognise_surface (no plane re-axing here).
    Handle(Geom_Surface) surface = bs;
    {
      const Handle(Geom_Surface) ana = recognise_analytic(bs, analytic_tolerance);
      if (!ana.IsNull()) surface = ana;
    }
    std::vector<std::pair<bool, TopoDS_Wire>> wires;
    std::size_t at = 0;
    for (std::size_t loop = 0; loop < loop_count; ++loop) {
      TopoDS_Wire wire;
      data.builder.MakeWire(wire);
      for (std::size_t t = 0; t < loop_sizes[loop]; ++t, ++at) {
        const std::uint64_t edge = trims[2 * at];
        if (edge >= data.edges.size()) throw std::invalid_argument("trim edge out of range");
        const TopoDS_Edge& shared = data.edges[edge];
        if (trims[2 * at + 1] != 0) {
          data.builder.Add(wire, shared.Reversed());
        } else {
          data.builder.Add(wire, shared);
        }
      }
      wires.emplace_back(loop_outer[loop] != 0, wire);
    }
    std::stable_sort(wires.begin(), wires.end(),
                     [](const auto& a, const auto& b) { return a.first && !b.first; });
    if (wires.empty()) throw std::invalid_argument("face has no loop");
    BRepBuilderAPI_MakeFace mf(surface, wires[0].second, true);
    for (std::size_t w = 1; w < wires.size(); ++w) mf.Add(wires[w].second);
    if (!mf.IsDone()) return kKernelFailure;
    ShapeFix_Face fix(mf.Face());
    fix.SetPrecision(data.tolerance);
    fix.SetMaxTolerance(data.tolerance);
    fix.Perform();
    TopoDS_Face face = fix.Face();
    if (!BRepCheck_Analyzer(face).IsValid()) {
      ShapeFix_Shape fixer(face);
      fixer.Perform();
      const TopoDS_Shape fixed = fixer.Shape();
      if (fixed.ShapeType() == TopAbs_FACE && BRepCheck_Analyzer(fixed).IsValid()) {
        face = TopoDS::Face(fixed);
      }
    }
    if (reversed != 0) face = TopoDS::Face(face.Reversed());
    data.sew.Add(face);
    ++data.faces;
    return kOk;
  });
}

// Sew, close into an airtight solid when possible, push the result on the replay stack.
// *airtight (optional) = 1 exactly when the pushed result is the solid checked airtight here.
extern "C" std::int32_t narwhal_occt_adapter_brep_data_finish(void* const build,
                                                              void* const context,
                                                              std::int32_t* const airtight) noexcept {
  if (build == nullptr) return kInvalidArgument;
  if (airtight != nullptr) *airtight = 0;
  return replay_guard(context, [&](RecipeReplay& replay) {
    BrepDataBuild& data = *static_cast<BrepDataBuild*>(build);
    if (data.faces == 0) return kInvalidArgument;
    data.sew.Perform();
    const TopoDS_Shape sewn = data.sew.SewedShape();
    std::vector<TopoDS_Shell> shells;
    for (TopExp_Explorer explorer(sewn, TopAbs_SHELL); explorer.More(); explorer.Next()) {
      shells.push_back(TopoDS::Shell(explorer.Current()));
    }
    if (shells.empty() && sewn.ShapeType() == TopAbs_FACE) {
      TopoDS_Shell shell;
      data.builder.MakeShell(shell);
      data.builder.Add(shell, sewn);
      shells.push_back(shell);
    }
    if (shells.size() == 1) {
      try {
        const TopoDS_Solid solid = BRepBuilderAPI_MakeSolid(shells[0]).Solid();
        ShapeFix_Solid fs(solid);
        fs.Perform();
        const TopoDS_Shape out = fs.Solid();
        if (replay_airtight(out)) {
          replay.stack.push_back(out);
          if (airtight != nullptr) *airtight = 1;
          return kOk;
        }
      } catch (...) {
      }
    }
    if (sewn.ShapeType() == TopAbs_COMPOUND && shells.size() == 1) {
      replay.stack.push_back(shells[0]);
    } else {
      replay.stack.push_back(sewn);
    }
    return kOk;
  });
}

// Display edge -> recipe edge. `display` is the master the host tessellated (its edges in
// TopExp::MapShapes order are the display topology indices); `operand` is the shape a
// fillet/chamfer recipe replays its 'a' into. out[i] = the 1-based operand edge that is the
// SAME edge as display edge i (both end vertices and the curve midpoint within `tolerance`),
// 0 for a degenerated edge or no unique match. Matching by geometry, not by position in a map,
// keeps the answer right even if a copy or a save reordered the topology.
extern "C" std::int32_t narwhal_occt_adapter_match_edges(
    const std::uint8_t* const display, const std::size_t display_length,
    const std::uint8_t* const operand, const std::size_t operand_length, const double tolerance,
    std::uint64_t* const out, const std::size_t capacity, std::size_t* const count) noexcept {
  if (display == nullptr || operand == nullptr || count == nullptr || !(tolerance > 0.0)) {
    return kInvalidArgument;
  }
  TopoDS_Shape a, b;
  try {
    a = deserialize_shape(display, display_length);
    b = deserialize_shape(operand, operand_length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    BevelMap da, db;
    TopExp::MapShapes(a, TopAbs_EDGE, da);
    TopExp::MapShapes(b, TopAbs_EDGE, db);
    *count = static_cast<std::size_t>(da.Extent());
    if (out == nullptr || capacity < *count) return kOk;
    struct Key {
      bool usable = false;
      gp_Pnt first, last, mid;
    };
    auto key = [](const TopoDS_Shape& shape) {
      Key k;
      const TopoDS_Edge edge = TopoDS::Edge(shape);
      if (BRep_Tool::Degenerated(edge)) return k;
      const TopoDS_Vertex v0 = TopExp::FirstVertex(edge, true), v1 = TopExp::LastVertex(edge, true);
      if (v0.IsNull() || v1.IsNull()) return k;
      const BRepAdaptor_Curve curve(edge);
      k.first = BRep_Tool::Pnt(v0);
      k.last = BRep_Tool::Pnt(v1);
      k.mid = curve.Value(0.5 * (curve.FirstParameter() + curve.LastParameter()));
      k.usable = true;
      return k;
    };
    std::vector<Key> keys;
    for (int j = 1; j <= db.Extent(); ++j) keys.push_back(key(db(j)));
    for (int i = 1; i <= da.Extent(); ++i) {
      const Key k = key(da(i));
      std::uint64_t found = 0;
      int matches = 0;
      if (k.usable) {
        for (std::size_t j = 0; j < keys.size(); ++j) {
          const Key& o = keys[j];
          if (!o.usable) continue;
          const bool ends = (k.first.Distance(o.first) <= tolerance && k.last.Distance(o.last) <= tolerance) ||
                            (k.first.Distance(o.last) <= tolerance && k.last.Distance(o.first) <= tolerance);
          if (ends && k.mid.Distance(o.mid) <= tolerance) {
            found = j + 1;
            ++matches;
          }
        }
      }
      out[i - 1] = matches == 1 ? found : 0;
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Tests: out[0] the widest edge tolerance, out[1..6] faces by kind (plane, cylinder,
// cone, sphere, torus, B-spline or Bezier), out[7] the torus faces' widest minor
// radius error from `radius` (0 where there is none).
extern "C" std::int32_t narwhal_occt_adapter_bevel_exactness(
    const std::uint8_t* const data, const std::size_t length, const double radius,
    double* const out) noexcept {
  if (data == nullptr || out == nullptr) return kInvalidArgument;
  try {
    const TopoDS_Shape shape = deserialize_shape(data, length);
    std::fill(out, out + 8, 0.0);
    for (TopExp_Explorer e(shape, TopAbs_EDGE); e.More(); e.Next()) {
      out[0] = std::max(out[0], BRep_Tool::Tolerance(TopoDS::Edge(e.Current())));
    }
    for (TopExp_Explorer f(shape, TopAbs_FACE); f.More(); f.Next()) {
      const BRepAdaptor_Surface surface(TopoDS::Face(f.Current()), false);
      switch (surface.GetType()) {
        case GeomAbs_Plane: out[1] += 1; break;
        case GeomAbs_Cylinder: out[2] += 1; break;
        case GeomAbs_Cone: out[3] += 1; break;
        case GeomAbs_Sphere: out[4] += 1; break;
        case GeomAbs_Torus:
          out[5] += 1;
          out[7] = std::max(out[7], std::abs(surface.Torus().MinorRadius() - radius));
          break;
        case GeomAbs_BSplineSurface:
        case GeomAbs_BezierSurface: out[6] += 1; break;
        default: break;
      }
    }
    return kOk;
  } catch (...) {
    return kMalformedBrep;
  }
}
