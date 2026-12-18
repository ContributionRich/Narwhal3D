// Display tessellation (occt_backend.tessellate / tessellate_with_edges /
// document_proxy_tessellation). DISPLAY ONLY: the mesh is computed on a mesh-free copy
// of the shape and is never document geometry.
#include <BRepMesh_IncrementalMesh.hxx>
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
