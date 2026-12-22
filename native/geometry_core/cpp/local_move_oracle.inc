// Acceptance oracle for exact topology-local B-rep moves (formerly the Python/OCP
// spike/local_brep_move_oracle.py). It judges a moved solid against its parent WITHOUT the
// production local-move construction: it reads both shapes straight from BinTools bytes and
// uses only stock OCCT reads -- TopExp::MapShapes, adaptors, the face classifier,
// BRepExtrema, BRepGProp, BRepCheck/BRepAlgoAPI_Check. It calls no helper of this adapter
// (src/local_move_oracle.rs scans this file to keep it that way), so a native move is judged
// by code that shares nothing with the C++ producer.
//
// Limits, stated precisely:
// * Geometric correspondence is a FINITE SAMPLE test, both directions, point-to-shape
//   distance: 25 points per edge; for a face a 9x9 UV grid kept where the classifier says IN,
//   plus 13 points per boundary edge. Not a Hausdorff bound.
// * Topology counts, airtightness, validity, the face-type whitelist and BSpline degrees are
//   OCCT reads, not samples. Volume, area and length are OCCT numerical integrations.
// * Edge families use GeomConvert_CurveToAnaCurve with a gap of Precision::PConfusion(). A
//   prefilter only: it can add a rejection, never an acceptance.
//
// Indices are 1-based in TopExp::MapShapes order, the order production ids use.
#include <BRepBuilderAPI_MakePolygon.hxx>

namespace local_move_oracle {

using Map = TopTools_IndexedMapOfShape;

TopoDS_Shape read(const std::uint8_t* data, std::size_t length) {
  std::istringstream input(std::string(reinterpret_cast<const char*>(data), length),
                           std::ios::in | std::ios::binary);
  TopoDS_Shape shape;
  BinTools::Read(shape, input);
  if (shape.IsNull()) throw std::invalid_argument("oracle: empty shape");
  return shape;
}

struct Topology {
  Map faces, edges, vertices;
  explicit Topology(const TopoDS_Shape& shape) {
    TopExp::MapShapes(shape, TopAbs_FACE, faces);
    TopExp::MapShapes(shape, TopAbs_EDGE, edges);
    TopExp::MapShapes(shape, TopAbs_VERTEX, vertices);
  }
};

gp_Pnt point(const TopoDS_Shape& vertex) { return BRep_Tool::Pnt(TopoDS::Vertex(vertex)); }

void bounds(const TopoDS_Shape& shape, double out[6]) {
  Bnd_Box box;
  box.SetGap(0.0);
  BRepBndLib::AddOptimal(shape, box, false, false);
  box.Get(out[0], out[1], out[2], out[3], out[4], out[5]);
}

// 128 ULPs of the largest coordinate, floored at 1e-9.
double independent_tolerance(const TopoDS_Shape& shape) {
  double box[6];
  bounds(shape, box);
  double coordinate = 1.0;
  for (double value : box) coordinate = std::max(coordinate, std::abs(value));
  const double ulp = std::nextafter(coordinate, INFINITY) - coordinate;
  return std::max(1e-9, 128.0 * ulp);
}

double stored_tolerance(const TopoDS_Shape& shape) {
  return std::max({BRep_Tool::MaxTolerance(shape, TopAbs_VERTEX),
                   BRep_Tool::MaxTolerance(shape, TopAbs_EDGE),
                   BRep_Tool::MaxTolerance(shape, TopAbs_FACE)});
}

// Unique children of `shape` of `kind`, in explorer walk order.
std::vector<TopoDS_Shape> children(const TopoDS_Shape& shape, TopAbs_ShapeEnum kind) {
  std::vector<TopoDS_Shape> found;
  for (TopExp_Explorer it(shape, kind); it.More(); it.Next()) {
    const TopoDS_Shape& child = it.Current();
    if (std::none_of(found.begin(), found.end(),
                     [&](const TopoDS_Shape& old) { return old.IsSame(child); }))
      found.push_back(child);
  }
  return found;
}

// 0-based positions of `shape`'s `kind` children in `pool`.
std::vector<int> indices(const TopoDS_Shape& shape, TopAbs_ShapeEnum kind, const Map& pool) {
  std::vector<int> out;
  for (const TopoDS_Shape& child : children(shape, kind)) out.push_back(pool.FindIndex(child) - 1);
  return out;
}

std::string curve_family(const TopoDS_Edge& edge) {
  if (BRep_Tool::Degenerated(edge)) return "DEGENERATED";
  BRepAdaptor_Curve adaptor(edge);
  if (adaptor.GetType() != GeomAbs_BSplineCurve) return std::to_string(adaptor.GetType());
  const double first = adaptor.FirstParameter(), last = adaptor.LastParameter();
  double f = 0.0, l = 0.0;
  Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, f, l);
  if (curve.IsNull()) return "BSPLINECURVE";
  Handle(Geom_Curve) trimmed = new Geom_TrimmedCurve(curve, first, last);
  // Curved targets first: OCCT reports a misleading tiny LINE gap for a rational arc.
  const std::pair<GeomAbs_CurveType, const char*> targets[] = {
      {GeomAbs_Circle, "1"}, {GeomAbs_Ellipse, "2"}, {GeomAbs_Line, "0"}};
  for (const auto& [target, name] : targets) {
    GeomConvert_CurveToAnaCurve converter(trimmed);
    converter.SetTarget(target);
    bool converted = false;
    Handle(Geom_Curve) result;
    double new_first = first, new_last = last;
    try {
      converted = converter.ConvertToAnalytical(Precision::PConfusion(), result, first, last,
                                                new_first, new_last);
    } catch (const Standard_Failure&) {
      converted = false;
    }
    if (converted && converter.Gap() <= Precision::PConfusion()) return name;
  }
  return "BSPLINECURVE";
}

std::vector<gp_Pnt> edge_samples(const TopoDS_Edge& edge, int count) {
  BRepAdaptor_Curve adaptor(edge);
  const double first = adaptor.FirstParameter(), last = adaptor.LastParameter();
  std::vector<gp_Pnt> out;
  for (int i = 0; i < count; ++i) out.push_back(adaptor.Value(first + (last - first) * i / (count - 1)));
  return out;
}

// 9x9 interior UV grid (classifier IN only) plus 13 points per boundary edge.
std::vector<gp_Pnt> face_samples(const TopoDS_Face& face) {
  BRepAdaptor_Surface adaptor(face);
  double u0, u1, v0, v1;
  BRepTools::UVBounds(face, u0, u1, v0, v1);
  std::vector<gp_Pnt> out;
  for (int i = 1; i < 10; ++i) {
    for (int j = 1; j < 10; ++j) {
      const double u = u0 + (u1 - u0) * i / 10.0, v = v0 + (v1 - v0) * j / 10.0;
      if (BRepClass_FaceClassifier(face, gp_Pnt2d(u, v), 1e-9).State() == TopAbs_IN)
        out.push_back(adaptor.Value(u, v));
    }
  }
  for (const TopoDS_Shape& edge : children(face, TopAbs_EDGE)) {
    if (!BRep_Tool::Degenerated(TopoDS::Edge(edge))) {
      auto more = edge_samples(TopoDS::Edge(edge), 13);
      out.insert(out.end(), more.begin(), more.end());
    }
  }
  if (out.empty()) throw std::runtime_error("oracle face found no support samples");
  return out;
}

double point_shape_distance(const gp_Pnt& value, const TopoDS_Shape& shape) {
  BRepExtrema_DistShapeShape extrema(BRepBuilderAPI_MakeVertex(value).Vertex(), shape);
  extrema.Perform();
  return extrema.IsDone() ? extrema.Value() : INFINITY;
}

double part_measure(const TopoDS_Shape& part, bool edge) {
  GProp_GProps props;
  if (edge) {
    BRepGProp::LinearProperties(part, props);
  } else {
    BRepGProp::SurfaceProperties(part, props, 1e-11);
  }
  return props.Mass();
}

// Same family, same length/area within noise, and every sample of each part, translated by
// +vector / -vector, lies within `tolerance` of the other part.
bool part_matches(const TopoDS_Shape& old, const TopoDS_Shape& candidate, bool face,
                  const gp_Vec& vector, double tolerance) {
  std::vector<gp_Pnt> old_samples, candidate_samples;
  if (face) {
    if (BRepAdaptor_Surface(TopoDS::Face(old)).GetType() !=
        BRepAdaptor_Surface(TopoDS::Face(candidate)).GetType())
      return false;
    old_samples = face_samples(TopoDS::Face(old));
    candidate_samples = face_samples(TopoDS::Face(candidate));
  } else {
    if (curve_family(TopoDS::Edge(old)) != curve_family(TopoDS::Edge(candidate))) return false;
    old_samples = edge_samples(TopoDS::Edge(old), 25);
    candidate_samples = edge_samples(TopoDS::Edge(candidate), 25);
  }
  const double old_mass = part_measure(old, !face), new_mass = part_measure(candidate, !face);
  const double noise = face ? 8.0 * tolerance * std::max(std::sqrt(std::abs(old_mass)), tolerance)
                            : 8.0 * tolerance;
  if (std::abs(new_mass - old_mass) >
      std::max(2.5e-7 * std::max(tolerance, std::abs(old_mass)), noise))
    return false;
  for (const gp_Pnt& sample : old_samples)
    if (point_shape_distance(sample.Translated(vector), candidate) > tolerance) return false;
  for (const gp_Pnt& sample : candidate_samples)
    if (point_shape_distance(sample.Translated(-vector), old) > tolerance) return false;
  return true;
}

std::set<int> moved_vertices(const Topology& topology, std::uint32_t kind, int index) {
  std::set<int> moved;
  if (kind == 1) {
    for (int edge : indices(topology.faces(index), TopAbs_EDGE, topology.edges))
      for (int vertex : indices(topology.edges(edge + 1), TopAbs_VERTEX, topology.vertices))
        moved.insert(vertex);
  } else if (kind == 2) {
    for (int vertex : indices(topology.edges(index), TopAbs_VERTEX, topology.vertices))
      moved.insert(vertex);
  } else {
    moved.insert(index - 1);
  }
  return moved;
}

std::vector<int> translated_matches(const TopoDS_Shape& before, const TopoDS_Shape& after,
                                    std::uint32_t kind, int index, const gp_Vec& vector,
                                    double tolerance) {
  const Topology old_parts(before), new_parts(after);
  std::vector<int> out;
  if (kind == 3) {
    const gp_Pnt target = point(old_parts.vertices(index)).Translated(vector);
    for (int i = 1; i <= new_parts.vertices.Extent(); ++i)
      if (point(new_parts.vertices(i)).Distance(target) <= tolerance) out.push_back(i);
    return out;
  }
  const Map& pool = kind == 1 ? new_parts.faces : new_parts.edges;
  const TopoDS_Shape& old = kind == 1 ? old_parts.faces(index) : old_parts.edges(index);
  for (int i = 1; i <= pool.Extent(); ++i)
    if (part_matches(old, pool(i), kind == 1, vector, tolerance)) out.push_back(i);
  return out;
}

// Old vertices map one-to-one onto new ones: moved ones translated, others fixed.
bool strict_vertex_containment(const TopoDS_Shape& before, const TopoDS_Shape& after,
                               std::uint32_t kind, int index, const gp_Vec& vector) {
  const Topology old_parts(before), new_parts(after);
  if (old_parts.vertices.Extent() != new_parts.vertices.Extent()) return false;
  const std::set<int> moved = moved_vertices(old_parts, kind, index);
  const double tolerance = independent_tolerance(before);
  std::set<int> unused;
  for (int i = 0; i < new_parts.vertices.Extent(); ++i) unused.insert(i);
  for (int i = 0; i < old_parts.vertices.Extent(); ++i) {
    gp_Pnt expected = point(old_parts.vertices(i + 1));
    if (moved.count(i)) expected.Translate(vector);
    std::vector<int> matches;
    for (int j : unused)
      if (expected.Distance(point(new_parts.vertices(j + 1))) <= tolerance) matches.push_back(j);
    if (matches.size() != 1) return false;
    unused.erase(matches[0]);
  }
  return unused.empty();
}

// Every face touching no moved vertex has exactly one identical face in `after`.
bool unchanged_faces_preserved(const TopoDS_Shape& before, const TopoDS_Shape& after,
                               std::uint32_t kind, int index) {
  const Topology old_parts(before), new_parts(after);
  const std::set<int> moved = moved_vertices(old_parts, kind, index);
  std::set<int> changed_edges;
  for (int e = 1; e <= old_parts.edges.Extent(); ++e)
    for (int vertex : indices(old_parts.edges(e), TopAbs_VERTEX, old_parts.vertices))
      if (moved.count(vertex)) changed_edges.insert(e - 1);
  const double tolerance = std::max({independent_tolerance(before), stored_tolerance(before),
                                     Precision::Confusion()});
  for (int f = 1; f <= old_parts.faces.Extent(); ++f) {
    bool touched = false;
    for (int edge : indices(old_parts.faces(f), TopAbs_EDGE, old_parts.edges))
      touched = touched || changed_edges.count(edge) != 0;
    if (touched) continue;
    int matched = 0;
    for (int c = 1; c <= new_parts.faces.Extent(); ++c)
      matched += part_matches(old_parts.faces(f), new_parts.faces(c), true, gp_Vec(), tolerance);
    if (matched != 1) return false;
  }
  return true;
}

// Only PLANE/CYLINDER/SPHERE/BSPLINE faces, BSplines at most degree 8.
bool exact_face_subset(const TopoDS_Shape& shape) {
  const Topology parts(shape);
  for (int f = 1; f <= parts.faces.Extent(); ++f) {
    BRepAdaptor_Surface adaptor(TopoDS::Face(parts.faces(f)));
    switch (adaptor.GetType()) {
      case GeomAbs_Plane: case GeomAbs_Cylinder: case GeomAbs_Sphere: break;
      case GeomAbs_BSplineSurface: {
        Handle(Geom_BSplineSurface) surface = adaptor.BSpline();
        if (surface->UDegree() > 8 || surface->VDegree() > 8) return false;
        break;
      }
      default: return false;
    }
  }
  return true;
}

// A valid shape holding at least one solid whose shells are all closed.
bool airtight(const TopoDS_Shape& shape) {
  if (!BRepCheck_Analyzer(shape).IsValid()) return false;
  int solids = 0;
  for (TopExp_Explorer it(shape, TopAbs_SOLID); it.More(); it.Next()) ++solids;
  if (solids == 0) return false;
  for (TopExp_Explorer it(shape, TopAbs_SHELL); it.More(); it.Next())
    if (!BRep_Tool::IsClosed(it.Current())) return false;
  return true;
}

double volume(const TopoDS_Shape& shape) {
  GProp_GProps props;
  BRepGProp::VolumeProperties(shape, props);
  return props.Mass();
}

// Normal-angle jumps across every interior knot of full multiplicity (C0 lines).
void knot_normal_jumps(const Handle(Geom_BSplineSurface)& surface, std::vector<double>& jumps) {
  double u0, u1, v0, v1;
  surface->Bounds(u0, u1, v0, v1);
  for (int axis = 0; axis < 2; ++axis) {
    const int degree = axis == 0 ? surface->UDegree() : surface->VDegree();
    const int count = axis == 0 ? surface->NbUKnots() : surface->NbVKnots();
    for (int k = 2; k < count; ++k) {
      const int multiplicity = axis == 0 ? surface->UMultiplicity(k) : surface->VMultiplicity(k);
      if (multiplicity < degree) continue;
      auto knot = [&](int i) { return axis == 0 ? surface->UKnot(i) : surface->VKnot(i); };
      const double value = knot(k);
      const double delta = std::min(value - knot(k - 1), knot(k + 1) - value) * 1e-6;
      for (int sample = 1; sample < 10; ++sample) {
        const double cross = axis == 0 ? v0 + (v1 - v0) * sample / 10.0
                                       : u0 + (u1 - u0) * sample / 10.0;
        gp_Vec normals[2];
        for (int side = 0; side < 2; ++side) {
          const double at = value + (side == 0 ? -delta : delta);
          gp_Pnt p;
          gp_Vec du, dv;
          if (axis == 0) surface->D1(at, cross, p, du, dv); else surface->D1(cross, at, p, du, dv);
          normals[side] = du.Crossed(dv).Normalized();
        }
        jumps.push_back(std::acos(std::max(-1.0, std::min(1.0, normals[0].Dot(normals[1])))));
      }
    }
  }
}

std::int32_t write(const std::vector<double>& values, double* out, std::size_t capacity,
                   std::size_t* required) {
  *required = values.size();
  for (double value : values)
    if (!std::isfinite(value)) return kKernelFailure;
  if (capacity < values.size()) return kBufferTooSmall;
  std::copy(values.begin(), values.end(), out);
  return kOk;
}

}  // namespace local_move_oracle

// One oracle query; doubles out (two-pass through `required`). `kind` 1 face, 2 edge,
// 3 vertex; `index` 1-based. params: [vx, vy, vz, tolerance (<= 0: the default), extra].
//  1 verdicts(a before, b after): airtight, topology, selected, containment, unchanged,
//    face_subset, positive_volume, self_intersection (BRepAlgoAPI_Check) as 0/1
//  2 translated matches of a's part in b (1-based ids)
//  3 [stored tolerance of a]
//  4 [part `index` of a matches part `extra` of b, translated]
//  5 face `index` of a: [samples farther than `extra` from its outer wire, all samples]
//  6 knot normal jumps of every BSpline face of a
//  7 per part of `kind` in map order, 6 doubles: vertex point, edge bounds, face area
//    centroid (zero padded)
//  8 1-based edge ids of face `index` in explorer walk order
//  9 [BRepAlgoAPI_Check valid]
// 10 [volume, GeomAbs surface type of each face...]
// 11 bounds [xmin, ymin, zmin, xmax, ymax, zmax]
extern "C" std::int32_t narwhal_occt_adapter_local_move_oracle(
    std::uint32_t op, const std::uint8_t* a, std::size_t a_length, const std::uint8_t* b,
    std::size_t b_length, std::uint32_t kind, std::uint32_t index, const double* params,
    std::size_t param_count, double* out, std::size_t capacity, std::size_t* required) noexcept {
  namespace o = local_move_oracle;
  if (required == nullptr || a == nullptr || a_length == 0 || op < 1 || op > 11 ||
      (capacity != 0 && out == nullptr) || param_count > 5 ||
      (param_count != 0 && params == nullptr))
    return kInvalidArgument;
  const bool pair = op == 1 || op == 2 || op == 4;
  if (pair && (b == nullptr || b_length == 0)) return kInvalidArgument;
  if ((op <= 2 || op == 4 || op == 7) && (kind < 1 || kind > 3)) return kInvalidArgument;
  double p[5] = {0, 0, 0, 0, 0};
  for (std::size_t i = 0; i < param_count; ++i) p[i] = params[i];
  try {
    const TopoDS_Shape first = o::read(a, a_length);
    const TopoDS_Shape second = pair ? o::read(b, b_length) : TopoDS_Shape();
    const gp_Vec vector(p[0], p[1], p[2]);
    const double tolerance = p[3] > 0.0 ? p[3] : o::independent_tolerance(first);
    const o::Topology parts(first);
    const auto in_range = [&](const TopTools_IndexedMapOfShape& map, double at) {
      return at >= 1 && at <= map.Extent() && at == std::floor(at);
    };
    const TopTools_IndexedMapOfShape& own =
        kind == 1 ? parts.faces : (kind == 2 ? parts.edges : parts.vertices);
    if ((op <= 2 || op == 4) && !in_range(own, index)) return kInvalidArgument;
    if ((op == 5 || op == 8) && !in_range(parts.faces, index)) return kInvalidArgument;
    std::vector<double> values;
    const int at = static_cast<int>(index);
    switch (op) {
      case 1: {
        const o::Topology moved(second);
        values = {
            double(o::airtight(second)),
            double(parts.faces.Extent() == moved.faces.Extent() &&
                   parts.edges.Extent() == moved.edges.Extent() &&
                   parts.vertices.Extent() == moved.vertices.Extent()),
            double(o::translated_matches(first, second, kind, at, vector, tolerance).size() == 1),
            double(o::strict_vertex_containment(first, second, kind, at, vector)),
            double(o::unchanged_faces_preserved(first, second, kind, at)),
            double(o::exact_face_subset(second)),
            double(o::volume(second) > 0.0),
            double(BRepAlgoAPI_Check(second).IsValid()),
        };
        break;
      }
      case 2:
        for (int i : o::translated_matches(first, second, kind, at, vector, tolerance))
          values.push_back(i);
        break;
      case 3: values = {o::stored_tolerance(first)}; break;
      case 4: {
        if (kind == 3) return kInvalidArgument;
        const o::Topology other(second);
        const TopTools_IndexedMapOfShape& pool = kind == 1 ? other.faces : other.edges;
        if (!in_range(pool, p[4])) return kInvalidArgument;
        values = {double(o::part_matches(own(at), pool(static_cast<int>(p[4])), kind == 1,
                                         vector, tolerance))};
        break;
      }
      case 5: {
        const TopoDS_Face face = TopoDS::Face(parts.faces(at));
        const TopoDS_Wire wire = BRepTools::OuterWire(face);
        const auto samples = o::face_samples(face);
        double off = 0;
        for (const gp_Pnt& sample : samples) off += o::point_shape_distance(sample, wire) > p[4];
        values = {off, double(samples.size())};
        break;
      }
      case 6:
        for (int f = 1; f <= parts.faces.Extent(); ++f) {
          BRepAdaptor_Surface adaptor(TopoDS::Face(parts.faces(f)));
          if (adaptor.GetType() == GeomAbs_BSplineSurface)
            o::knot_normal_jumps(adaptor.BSpline(), values);
        }
        break;
      case 7:
        for (int i = 1; i <= own.Extent(); ++i) {
          double row[6] = {0, 0, 0, 0, 0, 0};
          if (kind == 3) {
            const gp_Pnt q = o::point(own(i));
            row[0] = q.X(); row[1] = q.Y(); row[2] = q.Z();
          } else if (kind == 2) {
            o::bounds(own(i), row);
          } else {
            GProp_GProps props;
            BRepGProp::SurfaceProperties(own(i), props, 1e-11);
            const gp_Pnt c = props.CentreOfMass();
            row[0] = c.X(); row[1] = c.Y(); row[2] = c.Z();
          }
          values.insert(values.end(), row, row + 6);
        }
        break;
      case 8:
        for (int edge : o::indices(parts.faces(at), TopAbs_EDGE, parts.edges))
          values.push_back(edge + 1);
        break;
      case 9: values = {double(BRepAlgoAPI_Check(first).IsValid())}; break;
      case 10:
        values = {o::volume(first)};
        for (int f = 1; f <= parts.faces.Extent(); ++f)
          values.push_back(BRepAdaptor_Surface(TopoDS::Face(parts.faces(f))).GetType());
        break;
      case 11: values.resize(6); o::bounds(first, values.data()); break;
    }
    return o::write(values, out, capacity, required);
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (const std::exception&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// A planar face on z = 0 bounded by the closed polygon through `count` (x, y) pairs, as
// BinTools bytes (two-pass through `required`). Negative-control input only.
extern "C" std::int32_t narwhal_occt_adapter_local_move_oracle_polygon_face(
    const double* xy, std::size_t count, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  if (xy == nullptr || count < 3 || count > 4096 || required == nullptr ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  try {
    BRepBuilderAPI_MakePolygon polygon;
    for (std::size_t i = 0; i < count; ++i) polygon.Add(gp_Pnt(xy[2 * i], xy[2 * i + 1], 0.0));
    polygon.Close();
    const TopoDS_Face face = BRepBuilderAPI_MakeFace(polygon.Wire(), true).Face();
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(face, stream);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
