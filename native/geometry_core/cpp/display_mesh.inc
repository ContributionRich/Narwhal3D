// Display tessellation (occt_backend.tessellate / tessellate_with_edges /
// document_proxy_tessellation). DISPLAY ONLY: the mesh is computed on a mesh-free copy
// of the shape and is never document geometry.
#include <BRepMesh_IncrementalMesh.hxx>
#include <BRepAdaptor_CompCurve.hxx>
#include <BRepTools.hxx>
#include <OSD_ThreadPool.hxx>
#include <TopoDS_Iterator.hxx>
#include <IMeshTools_Parameters.hxx>
#include <Poly_PolygonOnTriangulation.hxx>
#include <Poly_Triangulation.hxx>

namespace {

// occt_backend._premesh_extrusion_faces / _display_mesh / _document_proxy_mesh.
// A linear-extrusion face is straight along its direction, so its edges already carry its
// curvature: it is meshed first with surface-deflection control off and these interior
// limits (MEASURED bug #111: 12 s / 294k vertices -> 0.14 s / 5.8k), then the whole shape.
void display_mesh_shape(const TopoDS_Shape& shape, const double deflection, const double angle,
                        const bool premesh_extrusions) {
  if (premesh_extrusions) {
    IMeshTools_Parameters params;
    params.Deflection = deflection;
    params.Angle = angle;
    params.InParallel = true;
    params.ControlSurfaceDeflection = false;
    params.DeflectionInterior = deflection * 50.0;
    params.AngleInterior = std::max(angle, 1.0);
    for (TopExp_Explorer it(shape, TopAbs_FACE); it.More(); it.Next()) {
      const TopoDS_Face face = TopoDS::Face(it.Current());
      if (BRepAdaptor_Surface(face).GetType() == GeomAbs_SurfaceOfExtrusion) {
        BRepMesh_IncrementalMesh(face, params);
      }
    }
  }
  BRepMesh_IncrementalMesh(shape, deflection, false, angle, true);
}

// occt_backend._ruled_direction: 0 / 1 when the face is a straight-line ruling in u / v.
double display_ruled_direction(const TopoDS_Face& face) {
  try {
    BRepAdaptor_Surface surface(face, true);
    const GeomAbs_SurfaceType kind = surface.GetType();
    if (kind == GeomAbs_SurfaceOfExtrusion) return 1.0;
    if (kind == GeomAbs_BSplineSurface) {
      const Handle(Geom_BSplineSurface) bs = surface.BSpline();
      if (bs->VDegree() == 1 && bs->NbVPoles() == 2) return 1.0;
      if (bs->UDegree() == 1 && bs->NbUPoles() == 2) return 0.0;
    }
  } catch (...) {
  }
  return -1.0;
}

}  // namespace

// Mesh `data` (BinTools) for display and append one record per meshed face to `out`:
//   [nodes, triangles, has_uv, ruled, reversed, polygons,
//    xyz * nodes, uv * nodes (has_uv), abc * triangles (1-based),
//    per polygon: length, node indices (1-based)]
// `ruled` is -1 unless want_edges. Polygons are the face's VISIBLE topological edges
// (every edge except a periodic seam), once per face, only when want_edges.
// codec 0 = live display (deflection, angle); 1-4 = the frozen document proxy codecs.
extern "C" std::int32_t narwhal_occt_adapter_display_mesh(
    const std::uint8_t* data, const std::size_t length, const double deflection,
    const double angle, const std::uint32_t want_edges, const std::uint32_t codec,
    void* const sink_context,
    void (*const sink)(void*, const double*, std::size_t)) noexcept {
  if (data == nullptr || length == 0 || sink == nullptr || want_edges > 1 || codec > 4) {
    return kInvalidArgument;
  }
  TopoDS_Shape decoded;
  try {
    decoded = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    // Never mesh the shared decode cache: mesh a geometry-only copy, which carries no
    // stale triangulation (so the requested deflection always applies).
    const TopoDS_Shape shape = BRepBuilderAPI_Copy(decoded, true, false).Shape();
    if (codec == 0) {
      display_mesh_shape(shape, deflection, angle, true);
    } else {
      display_mesh_shape(shape, codec >= 3 ? 0.08 : 0.02, 0.3, codec == 2 || codec == 4);
    }
    TopTools_IndexedDataMapOfShapeListOfShape ancestors;
    std::vector<char> visible;
    if (want_edges == 1) {
      // occt_backend._edge_visibility: every edge is drawn except a periodic seam (one
      // face that is closed across it, or the same face listed twice).
      TopExp::MapShapesAndAncestors(shape, TopAbs_EDGE, TopAbs_FACE, ancestors);
      visible.assign(static_cast<std::size_t>(ancestors.Extent()) + 1, 0);
      for (int index = 1; index <= ancestors.Extent(); ++index) {
        const TopoDS_Edge edge = TopoDS::Edge(ancestors.FindKey(index));
        const TopTools_ListOfShape& faces = ancestors.FindFromIndex(index);
        bool seam = false;
        if (faces.Extent() == 1) {
          seam = BRep_Tool::IsClosed(edge, TopoDS::Face(faces.First()));
        } else if (faces.Extent() == 2) {
          seam = faces.First().IsSame(faces.Last());
        }
        visible[static_cast<std::size_t>(index)] = seam ? 0 : 1;
      }
    }
    std::vector<double> record;
    for (TopExp_Explorer it(shape, TopAbs_FACE); it.More(); it.Next()) {
      const TopoDS_Face face = TopoDS::Face(it.Current());
      TopLoc_Location loc;
      const Handle(Poly_Triangulation) tri = BRep_Tool::Triangulation(face, loc);
      if (tri.IsNull()) continue;
      const int nodes = tri->NbNodes();
      const int triangles = tri->NbTriangles();
      const bool has_uv = want_edges == 1 && tri->HasUVNodes();
      record.clear();
      record.push_back(nodes);
      record.push_back(triangles);
      record.push_back(has_uv ? 1.0 : 0.0);
      record.push_back(want_edges == 1 ? display_ruled_direction(face) : -1.0);
      record.push_back(face.Orientation() == TopAbs_REVERSED ? 1.0 : 0.0);
      record.push_back(0.0);  // polygon count, filled below
      const bool identity = loc.IsIdentity();
      const gp_Trsf trsf = loc.Transformation();
      for (int i = 1; i <= nodes; ++i) {
        gp_Pnt p = tri->Node(i);
        if (!identity) p.Transform(trsf);
        record.push_back(p.X());
        record.push_back(p.Y());
        record.push_back(p.Z());
      }
      if (has_uv) {
        for (int i = 1; i <= nodes; ++i) {
          const gp_Pnt2d uv = tri->UVNode(i);
          record.push_back(uv.X());
          record.push_back(uv.Y());
        }
      }
      for (int i = 1; i <= triangles; ++i) {
        int a = 0, b = 0, c = 0;
        tri->Triangle(i).Get(a, b, c);
        record.push_back(a);
        record.push_back(b);
        record.push_back(c);
      }
      if (want_edges == 1) {
        std::vector<int> seen;
        double polygons = 0.0;
        for (TopExp_Explorer edges(face, TopAbs_EDGE); edges.More(); edges.Next()) {
          const TopoDS_Edge edge = TopoDS::Edge(edges.Current());
          const int index = ancestors.FindIndex(edge);
          if (index < 1 || visible[static_cast<std::size_t>(index)] == 0 ||
              std::find(seen.begin(), seen.end(), index) != seen.end()) {
            continue;
          }
          seen.push_back(index);
          const Handle(Poly_PolygonOnTriangulation) polygon =
              BRep_Tool::PolygonOnTriangulation(edge, tri, loc);
          if (polygon.IsNull()) continue;
          const TColStd_Array1OfInteger& ids = polygon->Nodes();
          record.push_back(ids.Length());
          for (int k = ids.Lower(); k <= ids.Upper(); ++k) record.push_back(ids.Value(k));
          polygons += 1.0;
        }
        record[5] = polygons;
      }
      sink(sink_context, record.data(), record.size());
    }
    return kOk;
  } catch (...) {
    return kKernelFailure;
  }
}

// occt_backend.subobject_topology: the pickable parts of `data`, in the unique-shape map
// order that face / edge / vertex ids index (1-based). Streams through `sink`:
//   per unique face:   [nodes, triangles, xyz * nodes, abc * triangles (1-based, outward)]
//   then per edge:     [degenerated, points, xyz * points]  (GCPnts_TangentialDeflection)
//   then per vertex:   [x, y, z]
// preceded by the counts [faces, edges, vertices]. Face triangles are the DISPLAY mesh of a
// mesh-free copy (hit-testing only); edge points sample the EXACT curves.
#include <GCPnts_TangentialDeflection.hxx>
extern "C" std::int32_t narwhal_occt_adapter_subobject_topology(
    const std::uint8_t* data, const std::size_t length, const double deflection,
    const double angle, void* const sink_context,
    void (*const sink)(void*, const double*, std::size_t)) noexcept {
  if (data == nullptr || length == 0 || sink == nullptr) return kInvalidArgument;
  TopoDS_Shape decoded;
  try {
    decoded = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    const TopoDS_Shape shape = BRepBuilderAPI_Copy(decoded, true, false).Shape();
    display_mesh_shape(shape, deflection, angle, true);
    ShapeMap faces, edges, vertices;
    map_shapes(shape, TopAbs_FACE, faces);
    map_shapes(shape, TopAbs_EDGE, edges);
    map_shapes(shape, TopAbs_VERTEX, vertices);
    const double counts[3] = {static_cast<double>(faces.Extent()),
                              static_cast<double>(edges.Extent()),
                              static_cast<double>(vertices.Extent())};
    sink(sink_context, counts, 3);
    std::vector<double> record;
    for (int index = 1; index <= faces.Extent(); ++index) {
      const TopoDS_Face face = TopoDS::Face(faces.FindKey(index));
      TopLoc_Location loc;
      const Handle(Poly_Triangulation) tri = BRep_Tool::Triangulation(face, loc);
      record.clear();
      if (tri.IsNull()) {
        record = {0.0, 0.0};
      } else {
        const gp_Trsf trsf = loc.Transformation();
        record.push_back(tri->NbNodes());
        record.push_back(tri->NbTriangles());
        for (int i = 1; i <= tri->NbNodes(); ++i) {
          const gp_Pnt p = tri->Node(i).Transformed(trsf);
          record.push_back(p.X());
          record.push_back(p.Y());
          record.push_back(p.Z());
        }
        const bool flipped = face.Orientation() == TopAbs_REVERSED;
        for (int i = 1; i <= tri->NbTriangles(); ++i) {
          int a = 0, b = 0, c = 0;
          tri->Triangle(i).Get(a, b, c);
          if (flipped) std::swap(a, c);
          record.push_back(a);
          record.push_back(b);
          record.push_back(c);
        }
      }
      sink(sink_context, record.data(), record.size());
    }
    for (int index = 1; index <= edges.Extent(); ++index) {
      const TopoDS_Edge edge = TopoDS::Edge(edges.FindKey(index));
      record.clear();
      if (BRep_Tool::Degenerated(edge)) {
        record = {1.0, 0.0};
      } else {
        const BRepAdaptor_Curve curve(edge);
        const GCPnts_TangentialDeflection samples(curve, angle, deflection);
        record.push_back(0.0);
        record.push_back(samples.NbPoints());
        for (int i = 1; i <= samples.NbPoints(); ++i) {
          const gp_Pnt p = samples.Value(i);
          record.push_back(p.X());
          record.push_back(p.Y());
          record.push_back(p.Z());
        }
      }
      sink(sink_context, record.data(), record.size());
    }
    for (int index = 1; index <= vertices.Extent(); ++index) {
      const gp_Pnt p = BRep_Tool::Pnt(TopoDS::Vertex(vertices.FindKey(index)));
      const double xyz[3] = {p.X(), p.Y(), p.Z()};
      sink(sink_context, xyz, 3);
    }
    return kOk;
  } catch (...) {
    return kKernelFailure;
  }
}

// occt_backend.planar_polyhedron: `data` as vertices / outward planar face loops / straight
// edges, in the unique-map orders whose positions are the vertex / face / edge ids. Streams
// [status, index, type] then, when status == 0:
//   [vertices, xyz..., edges, (first, last vertex id)..., faces,
//    per face: loops, per loop: corners, vertex ids...]
// status: 0 ok, 1 not one closed solid, 2 edge `index` is curved, 3 face `index` is curved
// (`type` = GeomAbs_SurfaceType), 4 face `index` has fewer than three corners.
#include <BRepTools_WireExplorer.hxx>
extern "C" std::int32_t narwhal_occt_adapter_planar_polyhedron(
    const std::uint8_t* data, const std::size_t length, void* const sink_context,
    void (*const sink)(void*, const double*, std::size_t)) noexcept {
  if (data == nullptr || length == 0 || sink == nullptr) return kInvalidArgument;
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    auto refuse = [&](double status, double index, double type) {
      const double head[3] = {status, index, type};
      sink(sink_context, head, 3);
      return kOk;
    };
    if (!is_airtight(shape)) return refuse(1, 0, 0);
    ShapeMap vertices, edges, faces;
    map_shapes(shape, TopAbs_VERTEX, vertices);
    map_shapes(shape, TopAbs_EDGE, edges);
    map_shapes(shape, TopAbs_FACE, faces);
    std::vector<double> out;
    out.push_back(vertices.Extent());
    for (int i = 1; i <= vertices.Extent(); ++i) {
      const gp_Pnt p = BRep_Tool::Pnt(TopoDS::Vertex(vertices.FindKey(i)));
      out.push_back(p.X());
      out.push_back(p.Y());
      out.push_back(p.Z());
    }
    out.push_back(edges.Extent());
    for (int i = 1; i <= edges.Extent(); ++i) {
      const TopoDS_Edge edge = TopoDS::Edge(edges.FindKey(i));
      if (BRepAdaptor_Curve(edge).GetType() != GeomAbs_Line) return refuse(2, i, 0);
      out.push_back(vertices.FindIndex(TopExp::FirstVertex(edge)));
      out.push_back(vertices.FindIndex(TopExp::LastVertex(edge)));
    }
    out.push_back(faces.Extent());
    for (int i = 1; i <= faces.Extent(); ++i) {
      const TopoDS_Face face = TopoDS::Face(faces.FindKey(i));
      const GeomAbs_SurfaceType type = BRepAdaptor_Surface(face).GetType();
      if (type != GeomAbs_Plane) return refuse(3, i, static_cast<double>(type));
      auto loop_of = [&](const TopoDS_Wire& wire) {
        std::vector<double> ids;
        for (BRepTools_WireExplorer w(wire, face); w.More(); w.Next()) {
          ids.push_back(vertices.FindIndex(w.CurrentVertex()));
        }
        return ids;
      };
      const TopoDS_Wire outer_wire = BRepTools::OuterWire(face);
      std::vector<std::vector<double>> loops{loop_of(outer_wire)};
      if (loops[0].size() < 3) return refuse(4, i, 0);
      for (TopExp_Explorer w(face, TopAbs_WIRE); w.More(); w.Next()) {
        const TopoDS_Wire wire = TopoDS::Wire(w.Current());
        if (!wire.IsSame(outer_wire)) loops.push_back(loop_of(wire));
      }
      out.push_back(loops.size());
      for (const auto& loop : loops) {
        out.push_back(loop.size());
        out.insert(out.end(), loop.begin(), loop.end());
      }
    }
    const double ok[3] = {0, 0, 0};
    sink(sink_context, ok, 3);
    sink(sink_context, out.data(), out.size());
    return kOk;
  } catch (...) {
    return kKernelFailure;
  }
}

// occt_backend.local_continuity_report: the stored continuity class of every edge shared by
// exactly two distinct faces. counts[0..6] = C0 G1 C1 G2 C2 C3 CN (GeomAbs_Shape order),
// counts[7] = UNKNOWN (OCCT raised while reading it).
extern "C" std::int32_t narwhal_occt_adapter_continuity_counts(const std::uint8_t* data,
                                                               const std::size_t length,
                                                               std::uint64_t* const counts) noexcept {
  if (data == nullptr || length == 0 || counts == nullptr) return kInvalidArgument;
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    for (int i = 0; i < 8; ++i) counts[i] = 0;
    TopTools_IndexedDataMapOfShapeListOfShape ancestors;
    TopExp::MapShapesAndUniqueAncestors(shape, TopAbs_EDGE, TopAbs_FACE, ancestors);
    for (int i = 1; i <= ancestors.Extent(); ++i) {
      const TopTools_ListOfShape& faces = ancestors.FindFromIndex(i);
      if (faces.Extent() != 2) continue;
      try {
        const GeomAbs_Shape order = BRep_Tool::Continuity(
            TopoDS::Edge(ancestors.FindKey(i)), TopoDS::Face(faces.First()), TopoDS::Face(faces.Last()));
        const int slot = static_cast<int>(order);
        ++counts[slot >= 0 && slot < 7 ? slot : 7];
      } catch (...) {
        ++counts[7];
      }
    }
    return kOk;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.face_loops: the face's boundary, outer wire first, each loop in walking order
// (BRepTools_WireExplorer), every edge kept as its type in walking direction. Streams
// [loops, per loop: edges, per edge: 0 line a3 b3 | 1 arc center3 normal3 xaxis3 radius start
// end | 2 nurbs degree poles knots xyz... weights... knots...]. A larger shape gives every
// unique face's loops in map order, concatenated. An EDGE is one loop of itself
// (occt_backend.edge_at). `nurbs_only` writes every edge as NURBS (occt_backend._edge_dict).
extern "C" std::int32_t narwhal_occt_adapter_face_loops(
    const std::uint8_t* data, const std::size_t length, const std::uint32_t nurbs_only,
    void* const sink_context,
    void (*const sink)(void*, const double*, std::size_t)) noexcept {
  if (data == nullptr || length == 0 || sink == nullptr) return kInvalidArgument;
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    std::vector<double> out;
    auto xyz = [&out](const gp_XYZ& p) { out.insert(out.end(), {p.X(), p.Y(), p.Z()}); };
    auto emit = [&](const TopoDS_Edge& edge) {
        const bool reversed = edge.Orientation() == TopAbs_REVERSED;
        const BRepAdaptor_Curve adaptor(edge);
        double t0 = adaptor.FirstParameter();
        double t1 = adaptor.LastParameter();
        const GeomAbs_CurveType type = adaptor.GetType();
        if (nurbs_only == 0 && type == GeomAbs_Line) {
          const gp_XYZ p = adaptor.Value(t0).XYZ(), q = adaptor.Value(t1).XYZ();
          out.push_back(0.0);
          xyz(reversed ? q : p);
          xyz(reversed ? p : q);
        } else if (nurbs_only == 0 && type == GeomAbs_Circle) {
          const gp_Circ circle = adaptor.Circle();
          const gp_Ax2& axes = circle.Position();
          gp_XYZ normal = axes.Direction().XYZ();
          if (reversed) {
            // Walking backwards: flip the normal (so y flips) and negate the angles.
            normal.Reverse();
            const double start = -t1;
            t1 = -t0;
            t0 = start;
          }
          out.push_back(1.0);
          xyz(axes.Location().XYZ());
          xyz(normal);
          xyz(axes.XDirection().XYZ());
          out.insert(out.end(), {circle.Radius(), t0, t1});
        } else {
          double first = t0, last = t1;
          const Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, first, last);
          if (curve.IsNull()) throw Standard_Failure("edge without a 3-D curve");
          const Handle(Geom_BSplineCurve) bs =
              GeomConvert::CurveToBSplineCurve(new Geom_TrimmedCurve(curve, t0, t1));
          if (reversed) bs->Reverse();
          const int n = bs->NbPoles();
          std::vector<double> knots;
          for (int k = 1; k <= bs->NbKnots(); ++k) {
            for (int m = 0; m < bs->Multiplicity(k); ++m) knots.push_back(bs->Knot(k));
          }
          if (static_cast<int>(knots.size()) == n + bs->Degree() + 1) {
            knots.erase(knots.begin());
            knots.pop_back();
          }
          out.insert(out.end(), {2.0, static_cast<double>(bs->Degree()), static_cast<double>(n),
                                 static_cast<double>(knots.size())});
          for (int i = 1; i <= n; ++i) xyz(bs->Pole(i).XYZ());
          for (int i = 1; i <= n; ++i) out.push_back(bs->Weight(i));
          out.insert(out.end(), knots.begin(), knots.end());
        }
    };
    if (shape.ShapeType() == TopAbs_EDGE) {
      out.insert(out.end(), {1.0, 1.0});
      emit(TopoDS::Edge(shape));
    } else {
      // A FACE, or every unique face of a larger shape in map order (loops concatenated).
      ShapeMap faces;
      if (shape.ShapeType() == TopAbs_FACE) {
        faces.Add(shape);
      } else {
        map_shapes(shape, TopAbs_FACE, faces);
      }
      if (faces.Extent() == 0) return kInvalidArgument;
      const std::size_t total_at = out.size();
      out.push_back(0.0);
      std::size_t loops = 0;
      for (int f = 1; f <= faces.Extent(); ++f) {
        const TopoDS_Face face = TopoDS::Face(faces.FindKey(f));
        const TopoDS_Wire outer = BRepTools::OuterWire(face);
        std::vector<TopoDS_Wire> wires{outer};
        for (TopExp_Explorer explorer(face, TopAbs_WIRE); explorer.More(); explorer.Next()) {
          const TopoDS_Wire wire = TopoDS::Wire(explorer.Current());
          if (!wire.IsSame(outer)) wires.push_back(wire);
        }
        loops += wires.size();
        for (const TopoDS_Wire& wire : wires) {
          const std::size_t count_at = out.size();
          out.push_back(0.0);
          int edges = 0;
          for (BRepTools_WireExplorer walk(wire, face); walk.More(); walk.Next(), ++edges) {
            emit(walk.Current());
          }
          out[count_at] = edges;
        }
      }
      out[total_at] = static_cast<double>(loops);
    }
    sink(sink_context, out.data(), out.size());
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.face_plane: a PLANAR face's origin, x, y and OUTWARD normal (x cross y,
// flipped for a reversed face -- a mirrored solid has left-handed planes, so the plane's
// Direction() would point inward). 1 planar (out holds 12 doubles), 0 not planar.
extern "C" std::int32_t narwhal_occt_adapter_face_plane(const std::uint8_t* data,
                                                        const std::size_t length,
                                                        double* const out,
                                                        std::int32_t* const planar) noexcept {
  if (data == nullptr || length == 0 || out == nullptr || planar == nullptr) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    if (shape.ShapeType() != TopAbs_FACE) return kInvalidArgument;
    const BRepAdaptor_Surface surface(TopoDS::Face(shape));
    *planar = surface.GetType() == GeomAbs_Plane ? 1 : 0;
    if (*planar == 0) return kOk;
    const gp_Ax3 axes = surface.Plane().Position();
    gp_XYZ normal = axes.XDirection().XYZ().Crossed(axes.YDirection().XYZ());
    if (shape.Orientation() == TopAbs_REVERSED) normal.Reverse();
    const gp_XYZ values[4] = {axes.Location().XYZ(), axes.XDirection().XYZ(),
                              axes.YDirection().XYZ(), normal};
    for (int i = 0; i < 4; ++i) {
      out[3 * i] = values[i].X();
      out[3 * i + 1] = values[i].Y();
      out[3 * i + 2] = values[i].Z();
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.edge_adjacent_face_indices: the 1-based unique-face ids incident to unique edge
// `index`, ascending, in out[0..*count) (at most `capacity`, the face count suffices).
// kInvalidArgument when `index` is outside 1..edges.
extern "C" std::int32_t narwhal_occt_adapter_edge_faces(const std::uint8_t* data,
                                                        const std::size_t length,
                                                        const std::uint64_t index,
                                                        std::uint64_t* const out,
                                                        const std::size_t capacity,
                                                        std::size_t* const count) noexcept {
  if (data == nullptr || length == 0 || count == nullptr || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap edges, faces;
    map_shapes(shape, TopAbs_EDGE, edges);
    map_shapes(shape, TopAbs_FACE, faces);
    *count = static_cast<std::size_t>(edges.Extent());
    if (index < 1 || index > static_cast<std::uint64_t>(edges.Extent())) return kInvalidArgument;
    const TopoDS_Shape& target = edges.FindKey(static_cast<int>(index));
    std::vector<std::uint64_t> ids;
    for (int f = 1; f <= faces.Extent(); ++f) {
      for (TopExp_Explorer explorer(faces.FindKey(f), TopAbs_EDGE); explorer.More(); explorer.Next()) {
        if (explorer.Current().IsSame(target)) {
          ids.push_back(static_cast<std::uint64_t>(f));
          break;
        }
      }
    }
    *count = ids.size();
    if (ids.size() > capacity) return kBufferTooSmall;
    std::copy(ids.begin(), ids.end(), out);
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.has_non_manifold_edge: out[i] = how many DISTINCT faces use unique edge i+1
// (TopExp::MapShapes order), in one decode. An edge used by more than two faces is
// non-manifold. `*count` is the edge count; kBufferTooSmall when `capacity` is short.
extern "C" std::int32_t narwhal_occt_adapter_edge_face_counts(const std::uint8_t* data,
                                                              const std::size_t length,
                                                              std::uint32_t* const out,
                                                              const std::size_t capacity,
                                                              std::size_t* const count) noexcept {
  if (data == nullptr || length == 0 || count == nullptr || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap edges, faces;
    map_shapes(shape, TopAbs_EDGE, edges);
    map_shapes(shape, TopAbs_FACE, faces);
    const std::size_t n = static_cast<std::size_t>(edges.Extent());
    *count = n;
    if (n > capacity) return kBufferTooSmall;
    std::vector<std::uint32_t> counts(n, 0);
    std::vector<int> last(n, 0);
    for (int f = 1; f <= faces.Extent(); ++f) {
      for (TopExp_Explorer explorer(faces.FindKey(f), TopAbs_EDGE); explorer.More(); explorer.Next()) {
        const int e = edges.FindIndex(explorer.Current());
        if (e < 1) continue;
        if (last[e - 1] != f) {
          last[e - 1] = f;
          ++counts[e - 1];
        }
      }
    }
    std::copy(counts.begin(), counts.end(), out);
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.face_uv_info + point_uv_on_face: out[0..6) = u0 u1 v0 v1 u_period v_period
// (0 when not periodic) of the face's located surface, then (u, v) of each of the `count`
// xyz `points` projected onto that surface (ShapeAnalysis_Surface::ValueOfUV at `tol`).
// `out` holds 6 + 2 * count doubles.
extern "C" std::int32_t narwhal_occt_adapter_face_uv(const std::uint8_t* data,
                                                     const std::size_t length,
                                                     const double* const points,
                                                     const std::size_t count, const double tol,
                                                     double* const out) noexcept {
  if (data == nullptr || length == 0 || out == nullptr || (count != 0 && points == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    // A FACE, or a shape holding exactly one face (a one-face shell or compound).
    ShapeMap faces;
    map_shapes(shape, TopAbs_FACE, faces);
    if (faces.Extent() != 1) return kInvalidArgument;
    const TopoDS_Face face = TopoDS::Face(faces.FindKey(1));
    BRepTools::UVBounds(face, out[0], out[1], out[2], out[3]);
    const Handle(Geom_Surface) surface = BRep_Tool::Surface(face);
    if (surface.IsNull()) return kKernelFailure;
    out[4] = surface->IsUPeriodic() ? surface->UPeriod() : 0.0;
    out[5] = surface->IsVPeriodic() ? surface->VPeriod() : 0.0;
    for (std::size_t i = 0; i < count; ++i) {
      // A fresh analysis per point, as each retired Python call made one.
      ShapeAnalysis_Surface analysis(surface);
      const gp_Pnt2d uv = analysis.ValueOfUV(
          gp_Pnt(points[3 * i], points[3 * i + 1], points[3 * i + 2]), tol);
      out[6 + 2 * i] = uv.X();
      out[7 + 2 * i] = uv.Y();
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.document_planar_normalized_types: counts[t] = faces (explorer order, a shared
// face counted each time it is met) whose BRepAdaptor type is GeomAbs_SurfaceType t, except
// that a B-spline face GeomLib_IsPlanarSurface accepts at `tolerance` counts as a plane.
// Recognition only: no surface is altered.
extern "C" std::int32_t narwhal_occt_adapter_planar_normalized_types(
    const std::uint8_t* data, const std::size_t length, const double tolerance,
    std::uint64_t* const counts) noexcept {
  if (data == nullptr || length == 0 || counts == nullptr) return kInvalidArgument;
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    for (int i = 0; i < 11; ++i) counts[i] = 0;
    for (TopExp_Explorer explorer(shape, TopAbs_FACE); explorer.More(); explorer.Next()) {
      const TopoDS_Face face = TopoDS::Face(explorer.Current());
      int type = static_cast<int>(BRepAdaptor_Surface(face).GetType());
      if (type == static_cast<int>(GeomAbs_BSplineSurface) &&
          GeomLib_IsPlanarSurface(BRep_Tool::Surface(face), tolerance).IsPlanar()) {
        type = static_cast<int>(GeomAbs_Plane);
      }
      ++counts[type >= 0 && type < 11 ? type : 10];
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

namespace {
bool topology_kind(const std::uint32_t kind, TopAbs_ShapeEnum& type) {
  switch (kind) {
    case 1: type = TopAbs_FACE; return true;
    case 2: type = TopAbs_EDGE; return true;
    case 3: type = TopAbs_VERTEX; return true;
    default: return false;
  }
}
}  // namespace

// occt_backend.unique_faces / _unique_edges / _unique_vertices: every unique sub-shape of
// `kind` (1 face, 2 edge, 3 vertex) in TopExp::MapShapes order, each streamed to `sink` as
// its own BinTools blob (the map key: its location and orientation as first met).
// Kinds 4 (solid occurrences in explorer order), 5 (a compound's direct children) and 6 (a
// face's outer wire) are traversals, not unique maps.
extern "C" std::int32_t narwhal_occt_adapter_exact_face_part(
    const std::uint8_t* input, std::size_t length, std::uint32_t index,
    std::uint8_t* output, std::size_t capacity, std::size_t* required,
    std::uint32_t* face_count) noexcept {
  try {
    ShapeMap faces;
    map_shapes(decoded_distance_shape(input, length), TopAbs_FACE, faces);
    *face_count = static_cast<std::uint32_t>(faces.Extent());
    *required = 0;
    if (index == 0 || index > *face_count) return kOk;
    return copy_serialized(serialize_shape(faces.FindKey(static_cast<int>(index))), output, capacity, required);
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

extern "C" std::int32_t narwhal_occt_adapter_subshapes(
    const std::uint8_t* data, const std::size_t length, const std::uint32_t kind,
    void* const sink_context, void (*const sink)(void*, const std::uint8_t*, std::size_t)) noexcept {
  TopAbs_ShapeEnum type = TopAbs_SHAPE;
  if (data == nullptr || length == 0 || sink == nullptr ||
      !(kind == 4 || kind == 5 || kind == 6 || topology_kind(kind, type))) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    auto emit = [&](const TopoDS_Shape& part) {
      const std::string blob = serialize_shape(part);
      sink(sink_context, reinterpret_cast<const std::uint8_t*>(blob.data()), blob.size());
    };
    if (kind == 4) {
      // occt_backend.solid_components: every solid OCCURRENCE, in TopExp_Explorer order.
      for (TopExp_Explorer it(shape, TopAbs_SOLID); it.More(); it.Next()) emit(it.Current());
      return kOk;
    }
    if (kind == 5) {
      // occt_backend.join_unpack: a compound's direct children (TopoDS_Iterator, location
      // and orientation composed); anything but a compound is kPolicyRefused.
      if (shape.ShapeType() != TopAbs_COMPOUND) return kPolicyRefused;
      for (TopoDS_Iterator it(shape); it.More(); it.Next()) emit(it.Value());
      return kOk;
    }
    if (kind == 6) {
      // occt_backend._boundary: a FACE's outer wire (BRepTools::OuterWire); kPolicyRefused
      // for anything but a face or a face without one.
      if (shape.ShapeType() != TopAbs_FACE) return kPolicyRefused;
      const TopoDS_Wire outer = BRepTools::OuterWire(TopoDS::Face(shape));
      if (outer.IsNull()) return kPolicyRefused;
      emit(outer);
      return kOk;
    }
    ShapeMap parts;
    map_shapes(shape, type, parts);
    for (int i = 1; i <= parts.Extent(); ++i) {
      const std::string blob = serialize_shape(parts.FindKey(i));
      sink(sink_context, reinterpret_cast<const std::uint8_t*>(blob.data()), blob.size());
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// The unique-map ids (1-based) of the `other` kind related to part `index` of `kind`:
// below it (a face's edges/vertices, an edge's vertices) in first-met explorer order, or
// containing it (an edge's faces, a vertex's edges/faces) ascending; the same kind is the
// part itself. `*count` receives the id count (or the `kind` part count when `index` is
// out of range: kInvalidArgument); ids are written only when `capacity` holds them all.
extern "C" std::int32_t narwhal_occt_adapter_incidence(
    const std::uint8_t* data, const std::size_t length, const std::uint32_t kind,
    const std::uint64_t index, const std::uint32_t other, std::uint64_t* const out,
    const std::size_t capacity, std::size_t* const count) noexcept {
  TopAbs_ShapeEnum type, other_type;
  if (data == nullptr || length == 0 || count == nullptr || (capacity != 0 && out == nullptr) ||
      !topology_kind(kind, type) || !topology_kind(other, other_type)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap parts, others;
    map_shapes(shape, type, parts);
    map_shapes(shape, other_type, others);
    *count = static_cast<std::size_t>(parts.Extent());
    if (index < 1 || index > static_cast<std::uint64_t>(parts.Extent())) return kInvalidArgument;
    const TopoDS_Shape& part = parts.FindKey(static_cast<int>(index));
    std::vector<std::uint64_t> ids;
    if (other == kind) {
      ids.push_back(index);
    } else if (other > kind) {
      // Below: faces (1) hold edges (2) hold vertices (3).
      for (TopExp_Explorer explorer(part, other_type); explorer.More(); explorer.Next()) {
        const std::uint64_t id = static_cast<std::uint64_t>(others.FindIndex(explorer.Current()));
        if (id == 0) return kKernelFailure;
        if (std::find(ids.begin(), ids.end(), id) == ids.end()) ids.push_back(id);
      }
    } else {
      for (int k = 1; k <= others.Extent(); ++k) {
        for (TopExp_Explorer explorer(others.FindKey(k), type); explorer.More(); explorer.Next()) {
          if (explorer.Current().IsSame(part)) {
            ids.push_back(static_cast<std::uint64_t>(k));
            break;
          }
        }
      }
    }
    *count = ids.size();
    if (ids.size() > capacity) return kBufferTooSmall;
    std::copy(ids.begin(), ids.end(), out);
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// One unique part's light facts (occt_backend._face_type_name, edge_at, edge_midpoint,
// vertex_at, _local_point): out = [type, degenerated, x, y, z]. A face: its
// GeomAbs_SurfaceType. An edge: its GeomAbs_CurveType, 1 when degenerated, and the point
// at its parameter midpoint (NaN where a degenerated edge has none). A vertex: its point.
// `*count` receives the `kind` part count; an out-of-range `index` is kInvalidArgument.
extern "C" std::int32_t narwhal_occt_adapter_part_info(const std::uint8_t* data,
                                                       const std::size_t length,
                                                       const std::uint32_t kind,
                                                       const std::uint64_t index,
                                                       double* const out,
                                                       std::size_t* const count) noexcept {
  TopAbs_ShapeEnum type;
  if (data == nullptr || length == 0 || out == nullptr || count == nullptr ||
      !topology_kind(kind, type)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap parts;
    map_shapes(shape, type, parts);
    *count = static_cast<std::size_t>(parts.Extent());
    if (index < 1 || index > static_cast<std::uint64_t>(parts.Extent())) return kInvalidArgument;
    const TopoDS_Shape& part = parts.FindKey(static_cast<int>(index));
    const double nan = std::numeric_limits<double>::quiet_NaN();
    out[0] = 0.0;
    out[1] = 0.0;
    out[2] = out[3] = out[4] = nan;
    if (kind == 1) {
      out[0] = static_cast<double>(BRepAdaptor_Surface(TopoDS::Face(part)).GetType());
    } else if (kind == 2) {
      const TopoDS_Edge edge = TopoDS::Edge(part);
      out[1] = BRep_Tool::Degenerated(edge) ? 1.0 : 0.0;
      try {
        const BRepAdaptor_Curve adaptor(edge);
        out[0] = static_cast<double>(adaptor.GetType());
        const gp_Pnt p =
            adaptor.Value(0.5 * (adaptor.FirstParameter() + adaptor.LastParameter()));
        out[2] = p.X();
        out[3] = p.Y();
        out[4] = p.Z();
      } catch (const Standard_Failure&) {
        if (out[1] == 0.0) throw;
      }
    } else {
      const gp_Pnt p = BRep_Tool::Pnt(TopoDS::Vertex(part));
      out[2] = p.X();
      out[3] = p.Y();
      out[4] = p.Z();
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// The FROZEN schema-1 summary volume (occt_backend.document_schema1_volume): plain
// BRepGProp::VolumeProperties at eps 1e-13, deliberately NOT span_safe_volume -- saved
// documents recorded this exact algorithm, so it must not follow measurement improvements.
extern "C" std::int32_t narwhal_occt_adapter_schema1_volume(const std::uint8_t* data,
                                                            const std::size_t length,
                                                            double* const out) noexcept {
  if (data == nullptr || length == 0 || out == nullptr) return kInvalidArgument;
  try {
    const TopoDS_Shape shape = deserialize_shape(data, length);
    GProp_GProps properties;
    BRepGProp::VolumeProperties(shape, properties, 1e-13);
    *out = properties.Mass();
    return std::isfinite(*out) ? kOk : kKernelFailure;
  } catch (const Standard_Failure&) {
    return kMalformedBrep;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// This kernel's current BinTools encoding (occt_backend.document_current_binary_format).
extern "C" std::int32_t narwhal_occt_adapter_binary_format() noexcept {
  return static_cast<std::int32_t>(BinTools_FormatVersion_CURRENT);
}

// Bound this kernel's default OCCT thread pool (occt_backend.document_validation_threads):
// exact validation runs in THIS kernel, so this is the pool its parallel work uses.
// Returns the pool's resulting thread count; `threads` 0 only reads it.
extern "C" std::int32_t narwhal_occt_adapter_validation_threads(const std::int32_t threads) noexcept {
  if (threads < 0) return kInvalidArgument;
  try {
    const Handle(OSD_ThreadPool)& pool = OSD_ThreadPool::DefaultPool();
    if (threads > 0) pool->Init(threads);
    return static_cast<std::int32_t>(pool->NbThreads());
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Independent stock OCCT integration, not the application's span-safe rule.
extern "C" int narwhal_occt_adapter_crease_raw_area(
    const std::uint8_t* data, std::size_t length, double eps, double* out) noexcept {
  try {
    const auto shape = deserialize_shape(data,length);
    GProp_GProps props;
    BRepGProp::SurfaceProperties(shape,props,eps);
    const auto centre = props.CentreOfMass();
    out[0] = props.Mass(); out[1] = centre.X(); out[2] = centre.Y(); out[3] = centre.Z();
    for (int i = 0; i < 4; ++i) if (!std::isfinite(out[i])) return kKernelFailure;
    return kOk;
  } catch (...) { return kKernelFailure; }
}

// Preserve the original probe's OCCT constructors, independently of recipe
// replay. These exact fixtures exercise the bit-identical unknotted fast path.
extern "C" int narwhal_occt_adapter_crease_area_fixture(
    std::uint32_t kind, const std::uint8_t* cap, std::size_t length,
    std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  try {
    TopoDS_Shape shape;
    switch (kind) {
      case 0: shape = BRepPrimAPI_MakeBox(4,4,4).Shape(); break;
      case 1: shape = BRepPrimAPI_MakeCylinder(2,5).Shape(); break;
      case 2: shape = BRepPrimAPI_MakeCone(5,3,6).Shape(); break;
      case 3: shape = BRepPrimAPI_MakeSphere(3).Shape(); break;
      case 4: shape = BRepPrimAPI_MakeTorus(5,1).Shape(); break;
      case 5: shape = BRepAlgoAPI_Cut(BRepPrimAPI_MakeBox(4,4,4).Shape(),
          BRepPrimAPI_MakeCylinder(gp_Ax2(gp_Pnt(2,2,-1),gp_Dir(0,0,1)),1,6).Shape()).Shape(); break;
      case 6: {
        const auto box = BRepPrimAPI_MakeBox(4,4,4).Shape();
        BRepFilletAPI_MakeFillet fillet(box);
        for (TopExp_Explorer it(box,TopAbs_EDGE);it.More();it.Next()) fillet.Add(.5,TopoDS::Edge(it.Current()));
        shape = fillet.Shape(); break;
      }
      case 7: {
        BRepOffsetAPI_ThruSections ruled(true,true);
        for (int i = 0; i < 2; ++i) {
          const gp_Circ circle(gp_Ax2(gp_Pnt(2*i,0,5*i),gp_Dir(0,0,1)),2);
          ruled.AddWire(BRepBuilderAPI_MakeWire(BRepBuilderAPI_MakeEdge(circle).Edge()).Wire());
        }
        ruled.Build();
        if (!ruled.IsDone()) return kKernelFailure;
        shape = ruled.Shape(); break;
      }
      case 8: {
        const auto face = deserialize_shape(cap,length);
        if (face.ShapeType() != TopAbs_FACE) return kInvalidArgument;
        shape = BRepPrimAPI_MakeRevol(face,gp_Ax1(gp_Pnt(-1,0,0),gp_Dir(0,1,0)),
                                     std::acos(-1.)/2.).Shape(); break;
      }
      case 9: shape = BRepPrimAPI_MakePrism(BRepBuilderAPI_MakeFace(gp_Pln(),0,2,0,3).Face(),
                                           gp_Vec(0,0,1)).Shape(); break;
      default: return kInvalidArgument;
    }
    if (shape.IsNull()) return kKernelFailure;
    return copy_serialized(serialize_shape(shape),output,capacity,required);
  } catch (...) { return kKernelFailure; }
}

// Read both active topology range and spline support from the exact edge.
extern "C" int narwhal_occt_adapter_wrapped_edge_domain(
    const std::uint8_t* data, std::size_t length, double* out) noexcept {
  try {
    ShapeMap edges;
    map_shapes(deserialize_shape(data,length),TopAbs_EDGE,edges);
    if (edges.Extent() != 1) return kInvalidArgument;
    const BRepAdaptor_Curve edge(TopoDS::Edge(edges.FindKey(1)));
    if (edge.GetType() != GeomAbs_BSplineCurve) return kInvalidArgument;
    const auto curve = edge.BSpline();
    out[0] = edge.FirstParameter(); out[1] = edge.LastParameter();
    out[2] = curve->FirstParameter(); out[3] = curve->LastParameter();
    return kOk;
  } catch (...) { return kKernelFailure; }
}

// Exact extrusion fixtures with real pcurve trims. The literal UV geometry
// and the independent TopExp/classifier checks do not use the crease hatcher.
extern "C" int narwhal_occt_adapter_crease_trim_fixture(
    const std::uint8_t* data, std::size_t length, std::uint32_t mode,
    std::uint8_t* output, std::size_t capacity, std::size_t* required,
    double* facts) noexcept {
  try {
    const auto shape = deserialize_shape(data, length);
    Handle(Geom_SurfaceOfLinearExtrusion) surface;
    for (TopExp_Explorer face(shape, TopAbs_FACE); face.More(); face.Next()) {
      surface = Handle(Geom_SurfaceOfLinearExtrusion)::DownCast(
          BRep_Tool::Surface(TopoDS::Face(face.Current())));
      if (!surface.IsNull()) break;
    }
    if (surface.IsNull()) return kInvalidArgument;
    if (mode == 3) return copy_serialized(serialize_shape(
        BRepBuilderAPI_MakeEdge(surface->BasisCurve()).Edge()),output,capacity,required);
    const auto line = [](const gp_Pnt2d& a, const gp_Pnt2d& b) -> Handle(Geom2d_Line) {
      return new Geom2d_Line(a,gp_Dir2d(gp_Vec2d(a,b)));
    };
    const auto loop = [&](const std::array<gp_Pnt2d,4>& points) {
      BRepBuilderAPI_MakeWire wire;
      for (std::size_t i = 0; i < points.size(); ++i) {
        const auto& a = points[i]; const auto& b = points[(i+1)%points.size()];
        wire.Add(BRepBuilderAPI_MakeEdge(line(a,b),surface,0.,a.Distance(b)).Edge());
      }
      return wire.Wire();
    };
    TopoDS_Face face;
    if (mode < 2) {
      auto outer = loop({gp_Pnt2d(0,0),gp_Pnt2d(2,0),gp_Pnt2d(2,2),gp_Pnt2d(0,3)});
      auto hole = loop({gp_Pnt2d(.75,.8),gp_Pnt2d(.75,1.4),gp_Pnt2d(1.25,1.4),gp_Pnt2d(1.25,.8)});
      BRepBuilderAPI_MakeFace maker(surface,outer,true);
      maker.Add(hole);
      face = maker.Face();
      BRepLib::BuildCurves3d(face);
      if (!BRepCheck_Analyzer(face).IsValid()) return kKernelFailure;
      ShapeMap wires;
      map_shapes(face,TopAbs_WIRE,wires);
      if (wires.Extent() != 2 ||
          BRepClass_FaceClassifier(face,gp_Pnt2d(1.,1.1),1e-9).State() != TopAbs_OUT ||
          BRepClass_FaceClassifier(face,gp_Pnt2d(1.,.4),1e-9).State() != TopAbs_IN ||
          BRepClass_FaceClassifier(face,gp_Pnt2d(1.,2.),1e-9).State() != TopAbs_IN) return kPolicyRefused;
      gp_Vec offset(0.,0.,0.);
      if (mode == 1) {
        offset = gp_Vec(17.,-11.,4.);
        gp_Trsf transform;
        transform.SetTranslation(offset);
        face = TopoDS::Face(face.Moved(TopLoc_Location(transform)));
      }
      const auto base = surface->Value(1.,0.).Translated(offset);
      const auto gap = surface->Value(1.,1.1).Translated(offset);
      facts[0] = base.Z(); facts[1] = surface->Direction().Z();
      facts[2] = gap.X(); facts[3] = gap.Y(); facts[4] = gap.Z();
    } else {
      const std::array<gp_Pnt2d,4> corners{gp_Pnt2d(1,0),gp_Pnt2d(2,0),
          gp_Pnt2d(2+4e-6,2),gp_Pnt2d(1-6e-7,2)};
      std::array<TopoDS_Vertex,4> vertices;
      BRep_Builder builder;
      TopoDS_Wire wire;
      builder.MakeWire(wire);
      for (int i = 0; i < 4; ++i) {
        vertices[i] = BRepBuilderAPI_MakeVertex(surface->Value(corners[i].X(),corners[i].Y())).Vertex();
        builder.UpdateVertex(vertices[i],1e-5);
      }
      const std::array<gp_Pnt2d,4> exact{gp_Pnt2d(1,0),gp_Pnt2d(2,0),gp_Pnt2d(2,2),gp_Pnt2d(1,2)};
      for (int i = 0; i < 4; ++i) {
        const int j = (i+1)%4;
        if (i == 2) {
          TColgp_Array1OfPnt2d poles(1,3);
          poles.SetValue(1,corners[2]); poles.SetValue(2,gp_Pnt2d(1.5,2.1)); poles.SetValue(3,corners[3]);
          TColStd_Array1OfReal knots(1,2); knots.SetValue(1,0.); knots.SetValue(2,1.);
          TColStd_Array1OfInteger mult(1,2); mult.Init(3);
          Handle(Geom2d_BSplineCurve) top = new Geom2d_BSplineCurve(poles,knots,mult,2);
          builder.Add(wire,BRepBuilderAPI_MakeEdge(top,surface,vertices[i],vertices[j],0.,1.).Edge());
        } else {
          builder.Add(wire,BRepBuilderAPI_MakeEdge(line(exact[i],exact[j]),surface,
              vertices[i],vertices[j],0.,exact[i].Distance(exact[j])).Edge());
        }
      }
      face = BRepBuilderAPI_MakeFace(surface,wire,true).Face();
      BRepLib::BuildCurves3d(face);
      double v0,v1;
      BRepTools::UVBounds(face,facts[0],facts[1],v0,v1);
    }
    return copy_serialized(serialize_shape(face),output,capacity,required);
  } catch (...) { return kKernelFailure; }
}

// Regression witness independent of the crease generator. A face compound
// measures the trimmed boundary, not zero distance to a solid's interior.
extern "C" int narwhal_occt_adapter_crease_membership(
    const std::uint8_t* data, std::size_t length, const double* points,
    std::size_t count, double* distances) noexcept {
  try {
    const auto shape = deserialize_shape(data, length);
    ShapeMap faces;
    map_shapes(shape, TopAbs_FACE, faces);
    if (faces.Extent() == 0) return kInvalidArgument;
    BRep_Builder builder;
    TopoDS_Compound boundary;
    builder.MakeCompound(boundary);
    for (int i = 1; i <= faces.Extent(); ++i) builder.Add(boundary, faces.FindKey(i));
    for (std::size_t i = 0; i < count; ++i) {
      const auto* p = points + 3*i;
      const auto vertex = BRepBuilderAPI_MakeVertex(gp_Pnt(p[0],p[1],p[2])).Vertex();
      BRepExtrema_DistShapeShape distance(vertex, boundary);
      distance.Perform();
      if (!distance.IsDone() || !std::isfinite(distance.Value())) return kKernelFailure;
      distances[i] = distance.Value();
    }
    return kOk;
  } catch (...) { return kKernelFailure; }
}

// Independent fixture check: no tangent normalization or orientation decisions.
extern "C" int narwhal_occt_adapter_stationary_derivative_orders(
    const std::uint8_t* data, std::size_t length, double expected_knot,
    std::uint32_t* orders) noexcept {
  try {
    ShapeMap edges;
    map_shapes(deserialize_shape(data, length), TopAbs_EDGE, edges);
    if (edges.Extent() != 1) return kInvalidArgument;
    double first = 0., last = 0.;
    const auto curve = Handle(Geom_BSplineCurve)::DownCast(
        BRep_Tool::Curve(TopoDS::Edge(edges.FindKey(1)), first, last));
    if (curve.IsNull() || curve->NbKnots() != 3 || curve->Knot(2) != expected_knot)
      return kInvalidArgument;
    for (int side = 0; side < 2; ++side) {
      orders[side] = 0;
      for (int order = 1; order <= curve->Degree(); ++order) {
        const double magnitude = curve->LocalDN(expected_knot, 1+side, 2+side, order).Magnitude();
        if (!std::isfinite(magnitude)) return kKernelFailure;
        if (magnitude != 0.) { orders[side] = static_cast<std::uint32_t>(order); break; }
      }
    }
    return kOk;
  } catch (...) { return kKernelFailure; }
}

// occt_backend.extrusion_kink_parameters: the exact interior G1 breaks (extrusion_kinks, the
// same one-degree rule extrusion_crease_curves uses) of the 3D curve of the ONE edge in
// `data` -- none when that curve is not a B-spline. Writes up to `capacity` parameters and
// returns their count in *count (kBufferTooSmall when more). kPolicyRefused: an undefined
// one-sided tangent; kInvalidArgument: `data` does not hold exactly one edge.
extern "C" std::int32_t narwhal_occt_adapter_kink_parameters(const std::uint8_t* data,
                                                             const std::size_t length,
                                                             double* const out,
                                                             const std::size_t capacity,
                                                             std::size_t* const count) noexcept {
  if (data == nullptr || length == 0 || count == nullptr || (out == nullptr && capacity != 0)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap edges;
    map_shapes(shape, TopAbs_EDGE, edges);
    if (edges.Extent() != 1) return kInvalidArgument;
    double first = 0.0;
    double last = 0.0;
    const Handle(Geom_Curve) curve = BRep_Tool::Curve(TopoDS::Edge(edges.FindKey(1)), first, last);
    if (curve.IsNull()) return kInvalidArgument;
    std::vector<double> kinks;
    if (!extrusion_kinks(curve, kinks)) return kPolicyRefused;
    *count = kinks.size();
    if (kinks.size() > capacity) return kBufferTooSmall;
    std::copy(kinks.begin(), kinks.end(), out);
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.bevel_edge_endpoints: the oriented world end points of unique edge `index`
// (1-based): out = [first xyz, last xyz] from TopExp::FirstVertex/LastVertex with the
// edge's own orientation, i.e. its topological walking direction. `*count` receives the
// edge count; an out-of-range index is kInvalidArgument, a degenerated edge or a missing
// vertex kPolicyRefused.
extern "C" std::int32_t narwhal_occt_adapter_edge_ends(const std::uint8_t* data,
                                                       const std::size_t length,
                                                       const std::uint64_t index,
                                                       double* const out,
                                                       std::size_t* const count) noexcept {
  if (data == nullptr || length == 0 || out == nullptr || count == nullptr) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap edges;
    map_shapes(shape, TopAbs_EDGE, edges);
    *count = static_cast<std::size_t>(edges.Extent());
    if (index < 1 || index > static_cast<std::uint64_t>(edges.Extent())) return kInvalidArgument;
    const TopoDS_Edge edge = TopoDS::Edge(edges.FindKey(static_cast<int>(index)));
    const TopoDS_Vertex first = TopExp::FirstVertex(edge, Standard_True);
    const TopoDS_Vertex last = TopExp::LastVertex(edge, Standard_True);
    if (BRep_Tool::Degenerated(edge) || first.IsNull() || last.IsNull()) return kPolicyRefused;
    const gp_Pnt a = BRep_Tool::Pnt(first);
    const gp_Pnt b = BRep_Tool::Pnt(last);
    out[0] = a.X();
    out[1] = a.Y();
    out[2] = a.Z();
    out[3] = b.X();
    out[4] = b.Y();
    out[5] = b.Z();
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend._loop_samples: `per` points along the ONE wire in `data`, at the midpoints of
// `per` equal steps of its composite parameter (BRepAdaptor_CompCurve) -> out[3 * per].
// kInvalidArgument when `data` does not hold exactly one wire or `per` is 0.
extern "C" std::int32_t narwhal_occt_adapter_wire_samples(const std::uint8_t* data,
                                                          const std::size_t length,
                                                          const std::uint32_t per,
                                                          double* const out) noexcept {
  if (data == nullptr || length == 0 || out == nullptr || per == 0) return kInvalidArgument;
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap wires;
    map_shapes(shape, TopAbs_WIRE, wires);
    if (wires.Extent() != 1) return kInvalidArgument;
    const BRepAdaptor_CompCurve curve(TopoDS::Wire(wires.FindKey(1)));
    const double t0 = curve.FirstParameter();
    const double t1 = curve.LastParameter();
    for (std::uint32_t k = 0; k < per; ++k) {
      const gp_Pnt p = curve.Value(t0 + (t1 - t0) * (k + 0.5) / per);
      out[3 * k] = p.X();
      out[3 * k + 1] = p.Y();
      out[3 * k + 2] = p.Z();
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}
