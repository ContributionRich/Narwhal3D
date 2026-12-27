// Exact facts of the unique faces, edges and vertices of a shape, numbered as every other
// 1-based part index is (TopExp::MapShapes order: the edge ids of a bevel recipe, the part ids
// of a local move). Read from the B-rep's own surfaces and curves, never from a mesh.
namespace narwhal_sub_objects {

void push3(std::vector<double>& out, const gp_XYZ& v) {
  out.insert(out.end(), {v.X(), v.Y(), v.Z()});
}

// The count, then the sorted unique 1-based ids of `parts` in `map`.
void push_ids(std::vector<double>& out, const TopTools_ListOfShape& parts, const ShapeMap& map) {
  std::set<int> ids;
  for (TopTools_ListIteratorOfListOfShape it(parts); it.More(); it.Next()) {
    const int id = map.FindIndex(it.Value());
    if (id > 0) ids.insert(id);
  }
  out.push_back(static_cast<double>(ids.size()));
  for (const int id : ids) out.push_back(static_cast<double>(id));
}

void push_parts_of(std::vector<double>& out, const TopoDS_Shape& owner, const TopAbs_ShapeEnum type,
                   const ShapeMap& map) {
  TopTools_ListOfShape parts;
  for (TopExp_Explorer it(owner, type); it.More(); it.Next()) parts.Append(it.Current());
  push_ids(out, parts, map);
}

void push_owners_of(std::vector<double>& out, const TopoDS_Shape& part,
                    const TopTools_IndexedDataMapOfShapeListOfShape& owners, const ShapeMap& map) {
  const TopTools_ListOfShape none;
  push_ids(out, owners.Contains(part) ? owners.FindFromKey(part) : none, map);
}

// [surface type, concave, u degree, v degree, p0..p10]. p: plane location, OUTWARD normal;
// cylinder radius, axis location, axis direction; cone reference radius, half angle, apex,
// axis location, axis direction; sphere radius, centre; torus major, minor, centre, axis;
// revolution axis location, direction; extrusion direction. `concave` (cylinder, sphere): the
// outward normal points toward the axis or centre, as the wall of a hole does.
void push_face(std::vector<double>& out, const TopoDS_Face& face) {
  const BRepAdaptor_Surface surface(face);
  const GeomAbs_SurfaceType type = surface.GetType();
  const bool reversed = face.Orientation() == TopAbs_REVERSED;
  bool concave = false;
  double degree[2] = {0.0, 0.0};
  std::vector<double> p;
  switch (type) {
    case GeomAbs_Plane: {
      const gp_Pln plane = surface.Plane();
      gp_Dir normal = plane.Axis().Direction();
      if (reversed == plane.Direct()) normal.Reverse();
      push3(p, plane.Location().XYZ());
      push3(p, normal.XYZ());
      break;
    }
    case GeomAbs_Cylinder: {
      const gp_Cylinder cylinder = surface.Cylinder();
      concave = reversed == cylinder.Direct();
      p.push_back(cylinder.Radius());
      push3(p, cylinder.Location().XYZ());
      push3(p, cylinder.Axis().Direction().XYZ());
      break;
    }
    case GeomAbs_Cone: {
      const gp_Cone cone = surface.Cone();
      p.push_back(cone.RefRadius());
      p.push_back(cone.SemiAngle());
      push3(p, cone.Apex().XYZ());
      push3(p, cone.Location().XYZ());
      push3(p, cone.Axis().Direction().XYZ());
      break;
    }
    case GeomAbs_Sphere: {
      const gp_Sphere sphere = surface.Sphere();
      concave = reversed == sphere.Direct();
      p.push_back(sphere.Radius());
      push3(p, sphere.Location().XYZ());
      break;
    }
    case GeomAbs_Torus: {
      const gp_Torus torus = surface.Torus();
      p.push_back(torus.MajorRadius());
      p.push_back(torus.MinorRadius());
      push3(p, torus.Location().XYZ());
      push3(p, torus.Axis().Direction().XYZ());
      break;
    }
    case GeomAbs_SurfaceOfRevolution:
      push3(p, surface.AxeOfRevolution().Location().XYZ());
      push3(p, surface.AxeOfRevolution().Direction().XYZ());
      break;
    case GeomAbs_SurfaceOfExtrusion:
      push3(p, surface.Direction().XYZ());
      break;
    case GeomAbs_BSplineSurface:
    case GeomAbs_BezierSurface:
      degree[0] = surface.UDegree();
      degree[1] = surface.VDegree();
      break;
    default:
      break;
  }
  p.resize(11, 0.0);
  out.insert(out.end(), {static_cast<double>(type), concave ? 1.0 : 0.0, degree[0], degree[1]});
  out.insert(out.end(), p.begin(), p.end());
}

// [curve type (-1: a degenerated edge without a 3D curve), closed, degree, start xyz, end xyz,
// p0..p7]. p: circle centre, axis, radius; ellipse centre, axis, major, minor.
void push_edge(std::vector<double>& out, const TopoDS_Edge& edge) {
  if (BRep_Tool::Degenerated(edge) || !BRep_Tool::IsGeometric(edge)) {
    TopoDS_Vertex first, last;
    TopExp::Vertices(edge, first, last);
    const gp_Pnt at = first.IsNull() ? gp_Pnt() : BRep_Tool::Pnt(first);
    out.insert(out.end(), {-1.0, 1.0, 0.0});
    push3(out, at.XYZ());
    push3(out, at.XYZ());
    out.insert(out.end(), 8, 0.0);
    return;
  }
  const BRepAdaptor_Curve curve(edge);
  const GeomAbs_CurveType type = curve.GetType();
  double degree = 0.0;
  std::vector<double> p;
  switch (type) {
    case GeomAbs_Circle: {
      const gp_Circ circle = curve.Circle();
      push3(p, circle.Location().XYZ());
      push3(p, circle.Axis().Direction().XYZ());
      p.push_back(circle.Radius());
      break;
    }
    case GeomAbs_Ellipse: {
      const gp_Elips ellipse = curve.Ellipse();
      push3(p, ellipse.Location().XYZ());
      push3(p, ellipse.Axis().Direction().XYZ());
      p.push_back(ellipse.MajorRadius());
      p.push_back(ellipse.MinorRadius());
      break;
    }
    case GeomAbs_BSplineCurve:
    case GeomAbs_BezierCurve:
      degree = curve.Degree();
      break;
    default:
      break;
  }
  p.resize(8, 0.0);
  TopoDS_Vertex first, last;
  TopExp::Vertices(edge, first, last);
  const bool closed = !first.IsNull() && first.IsSame(last);
  out.insert(out.end(), {static_cast<double>(type), closed ? 1.0 : 0.0, degree});
  push3(out, curve.Value(curve.FirstParameter()).XYZ());
  push3(out, curve.Value(curve.LastParameter()).XYZ());
  out.insert(out.end(), p.begin(), p.end());
}

bool is_seam(const TopoDS_Edge& edge, const TopTools_IndexedDataMapOfShapeListOfShape& owners) {
  if (!owners.Contains(edge)) return false;
  for (TopTools_ListIteratorOfListOfShape it(owners.FindFromKey(edge)); it.More(); it.Next()) {
    if (BRep_Tool::IsClosed(edge, TopoDS::Face(it.Value()))) return true;
  }
  return false;
}

// The defining data push_face leaves out: NURBS poles, weights and knots, and samples of the
// other non-elementary surfaces over the face's own (u, v) box.
void push_face_shape(std::vector<double>& out, const TopoDS_Face& face) {
  const BRepAdaptor_Surface surface(face);
  Handle(Geom_BSplineSurface) nurbs;
  switch (surface.GetType()) {
    case GeomAbs_Plane: case GeomAbs_Cylinder: case GeomAbs_Cone: case GeomAbs_Sphere:
    case GeomAbs_Torus:
      return;
    case GeomAbs_BSplineSurface:
      nurbs = surface.BSpline();
      break;
    case GeomAbs_BezierSurface:
      nurbs = GeomConvert::SurfaceToBSplineSurface(surface.Bezier());
      break;
    default: {
      constexpr int kSamples = 8;
      const double u0 = surface.FirstUParameter(), v0 = surface.FirstVParameter();
      const double du = (surface.LastUParameter() - u0) / kSamples;
      const double dv = (surface.LastVParameter() - v0) / kSamples;
      for (int i = 0; i <= kSamples; ++i) {
        for (int j = 0; j <= kSamples; ++j) push3(out, surface.Value(u0 + i * du, v0 + j * dv).XYZ());
      }
      return;
    }
  }
  out.push_back(nurbs->NbUPoles());
  out.push_back(nurbs->NbVPoles());
  for (int i = 1; i <= nurbs->NbUPoles(); ++i) {
    for (int j = 1; j <= nurbs->NbVPoles(); ++j) {
      push3(out, nurbs->Pole(i, j).XYZ());
      out.push_back(nurbs->Weight(i, j));
    }
  }
  out.push_back(nurbs->NbUKnots());
  for (int i = 1; i <= nurbs->NbUKnots(); ++i) {
    out.push_back(nurbs->UKnot(i));
    out.push_back(nurbs->UMultiplicity(i));
  }
  out.push_back(nurbs->NbVKnots());
  for (int i = 1; i <= nurbs->NbVKnots(); ++i) {
    out.push_back(nurbs->VKnot(i));
    out.push_back(nurbs->VMultiplicity(i));
  }
}

// Points along an edge: with its end points and exact parameters they tell apart two arcs of
// one circle and two free-form edges with the same ends.
void push_edge_shape(std::vector<double>& out, const TopoDS_Edge& edge) {
  if (BRep_Tool::Degenerated(edge) || !BRep_Tool::IsGeometric(edge)) return;
  const BRepAdaptor_Curve curve(edge);
  const GeomAbs_CurveType type = curve.GetType();
  if (type == GeomAbs_Line) return;
  if (type == GeomAbs_BSplineCurve || type == GeomAbs_BezierCurve) {
    const Handle(Geom_BSplineCurve) nurbs =
        type == GeomAbs_BSplineCurve ? curve.BSpline()
                                     : GeomConvert::CurveToBSplineCurve(curve.Bezier());
    out.push_back(nurbs->NbPoles());
    for (int i = 1; i <= nurbs->NbPoles(); ++i) {
      push3(out, nurbs->Pole(i).XYZ());
      out.push_back(nurbs->Weight(i));
    }
    out.push_back(nurbs->NbKnots());
    for (int i = 1; i <= nurbs->NbKnots(); ++i) {
      out.push_back(nurbs->Knot(i));
      out.push_back(nurbs->Multiplicity(i));
    }
  }
  constexpr int kSamples = 8;
  const double first = curve.FirstParameter();
  const double step = (curve.LastParameter() - first) / kSamples;
  for (int i = 1; i < kSamples; ++i) push3(out, curve.Value(first + i * step).XYZ());
}

}  // namespace narwhal_sub_objects

// Facts of up to `count` parts of `kind` (1 face, 2 edge, 3 vertex) from 0-based `first`, one
// variable-length record each: a face is push_face's values, then [n, edge ids]; an edge is
// push_edge's values, seam (0/1), then [n, face ids], [n, vertex ids]; a vertex is xyz, then
// [n, edge ids]. `kind` 0 is the whole shape as one record (`first`, `count` unused): the three
// part counts, then every face, edge and vertex with push_face_shape / push_edge_shape. `total`
// receives the part count and `required` the double count.
extern "C" std::int32_t narwhal_occt_adapter_sub_objects(
    const std::uint8_t* data, const std::size_t length, const std::uint32_t kind,
    const std::size_t first, const std::size_t count, double* out, const std::size_t capacity,
    std::size_t* required, std::size_t* total) noexcept {
  if (data == nullptr || length == 0 || kind > 3U || required == nullptr ||
      total == nullptr || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    using namespace narwhal_sub_objects;
    ShapeMap faces, edges, vertices;
    map_shapes(shape, TopAbs_FACE, faces);
    map_shapes(shape, TopAbs_EDGE, edges);
    map_shapes(shape, TopAbs_VERTEX, vertices);
    TopTools_IndexedDataMapOfShapeListOfShape edge_faces, vertex_edges;
    if (kind == 0U || kind == 2U) {
      TopExp::MapShapesAndAncestors(shape, TopAbs_EDGE, TopAbs_FACE, edge_faces);
    }
    if (kind == 0U || kind == 3U) {
      TopExp::MapShapesAndAncestors(shape, TopAbs_VERTEX, TopAbs_EDGE, vertex_edges);
    }
    std::vector<double> values;
    const auto push_part = [&](const std::uint32_t type, const TopoDS_Shape& part) {
      if (type == 1U) {
        push_face(values, TopoDS::Face(part));
        push_parts_of(values, part, TopAbs_EDGE, edges);
      } else if (type == 2U) {
        const TopoDS_Edge edge = TopoDS::Edge(part);
        push_edge(values, edge);
        values.push_back(is_seam(edge, edge_faces) ? 1.0 : 0.0);
        push_owners_of(values, part, edge_faces, faces);
        push_parts_of(values, part, TopAbs_VERTEX, vertices);
      } else {
        push3(values, BRep_Tool::Pnt(TopoDS::Vertex(part)).XYZ());
        push_owners_of(values, part, vertex_edges, edges);
      }
    };
    if (kind == 0U) {
      *total = 1U;
      values = {static_cast<double>(faces.Extent()), static_cast<double>(edges.Extent()),
                static_cast<double>(vertices.Extent())};
      for (int i = 1; i <= faces.Extent(); ++i) {
        push_part(1U, faces.FindKey(i));
        push_face_shape(values, TopoDS::Face(faces.FindKey(i)));
      }
      for (int i = 1; i <= edges.Extent(); ++i) {
        push_part(2U, edges.FindKey(i));
        push_edge_shape(values, TopoDS::Edge(edges.FindKey(i)));
      }
      for (int i = 1; i <= vertices.Extent(); ++i) push_part(3U, vertices.FindKey(i));
    } else {
      const ShapeMap& parts = kind == 1U ? faces : kind == 2U ? edges : vertices;
      const std::size_t extent = static_cast<std::size_t>(parts.Extent());
      *total = extent;
      const std::size_t begin = std::min(first, extent);
      const std::size_t end = begin + std::min(count, extent - begin);
      for (std::size_t i = begin; i < end; ++i) {
        push_part(kind, parts.FindKey(static_cast<int>(i) + 1));
      }
    }
    for (const double value : values) {
      if (!std::isfinite(value)) return kKernelFailure;
    }
    *required = values.size();
    if (capacity < values.size()) return kBufferTooSmall;
    if (!values.empty()) std::memcpy(out, values.data(), values.size() * sizeof(double));
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}
