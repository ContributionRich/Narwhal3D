// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: ConnectSrf on two exact single-face masters. Each face is extended past its picked
// edge to the exact curve where the two surfaces meet and trimmed there. This file has the
// pair of PLANAR faces with STRAIGHT picked edges (connect_srf_curved.inc has the pairs with
// a curved surface): a plane's extension is the plane itself (Smooth
// and Line agree), so the extended face is the source face fused with the exact quad swept
// from the edge, square to it in the plane, to the intersection line, then cut by the
// half-plane on the face's side of that line -- every output face lies on the source's own
// plane with line edges. A face that already crosses the line is only cut. Refused by
// reason, never approximated:
//   1 a surface of a kind that is not implemented yet
//   2 the planes are parallel, or the line runs along the extension: they cannot meet
//   3 the picked edge is not a straight line (not implemented yet)
//   4 the line crosses the picked edge (one end would extend, the other shrink)
//   5 an input is not one face
//   6 the edge index is not an edge of that face
//   7 the surfaces cross in no curve of a closed form (not implemented yet)
//   8 a curved surface is closed, or has a side that is one point
//   9 a curved surface is trimmed (not implemented yet)
//  10 within reach they do not meet from side to side
//  11 Extension=Line for a surface whose tangents form no such surface (not implemented yet)
//  12 they meet at the picked edges already
#include <IntAna_QuadQuadGeo.hxx>
#include <BRepGProp.hxx>
#include <GProp_GProps.hxx>
#include <Bnd_Box.hxx>
#include <BRepBndLib.hxx>

namespace {
struct ConnectSrfRefusal {
  std::int32_t reason;
};

TopoDS_Face connect_single_face(const TopoDS_Shape& s) {
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(s, TopAbs_FACE, faces);
  if (faces.Extent() != 1) throw ConnectSrfRefusal{5};
  return TopoDS::Face(faces(1));
}

gp_Pln connect_plane(const TopoDS_Face& f) {
  BRepAdaptor_Surface s(f, false);
  if (s.GetType() != GeomAbs_Plane) throw ConnectSrfRefusal{1};
  return s.Plane();
}

TopoDS_Face connect_only_face(const TopoDS_Shape& s) {
  ShapeUpgrade_UnifySameDomain unify(s, true, true, false);
  unify.Build();
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(unify.Shape(), TopAbs_FACE, faces);
  if (faces.Extent() != 1) throw Standard_Failure("connect: not one face");
  return TopoDS::Face(faces(1));
}

TopoDS_Face connect_polygon_face(const gp_Pln& plane, const std::vector<gp_Pnt>& pts) {
  BRepBuilderAPI_MakePolygon polygon;
  for (const gp_Pnt& p : pts) polygon.Add(p);
  polygon.Close();
  BRepBuilderAPI_MakeFace face(plane, polygon.Wire(), true);
  if (!face.IsDone()) throw Standard_Failure("connect: polygon face");
  return face.Face();
}

// Face `face` on `plane`, extended past straight edge `edge` to line `line` and trimmed by it.
TopoDS_Face connect_one(const TopoDS_Face& face, const gp_Pln& plane, const TopoDS_Edge& edge,
                        const gp_Lin& line) {
  BRepAdaptor_Curve curve(edge);
  if (curve.GetType() != GeomAbs_Line) throw ConnectSrfRefusal{3};
  TopoDS_Vertex v0, v1;
  TopExp::Vertices(edge, v0, v1);
  const gp_Pnt p0 = BRep_Tool::Pnt(v0), p1 = BRep_Tool::Pnt(v1);
  const gp_Vec n(plane.Axis().Direction());
  const gp_Vec t(p0, p1);
  if (t.Magnitude() <= Precision::Confusion()) throw ConnectSrfRefusal{3};
  gp_Vec d = n.Crossed(t).Normalized();
  GProp_GProps props;
  BRepGProp::SurfaceProperties(face, props);
  const gp_Pnt mid((p0.XYZ() + p1.XYZ()) / 2.0);
  if (gp_Vec(mid, props.CentreOfMass()).Dot(d) > 0.0) d.Reverse();  // d points off the face
  const gp_Vec w(line.Direction());
  const gp_Pnt q = line.Location();
  const double den = d.Crossed(w).Dot(n);
  if (std::abs(den) <= 1e-12) throw ConnectSrfRefusal{2};
  auto reach = [&](const gp_Pnt& p) { return gp_Vec(p, q).Crossed(w).Dot(n) / den; };
  const double s0 = reach(p0), s1 = reach(p1);
  const double tol = 1e-9 * std::max({1.0, std::abs(s0), std::abs(s1), t.Magnitude()});
  if ((s0 > tol && s1 < -tol) || (s0 < -tol && s1 > tol)) throw ConnectSrfRefusal{4};
  TopoDS_Shape grown = face;
  if (s0 > tol || s1 > tol) {
    std::vector<gp_Pnt> quad{p0, p1};
    quad.push_back(p1.Translated(d * std::max(s1, 0.0)));
    if (s0 > tol) quad.push_back(p0.Translated(d * s0));
    if (s1 <= tol) quad.erase(quad.begin() + 2);
    BRepAlgoAPI_Fuse fuse(face, connect_polygon_face(plane, quad));
    if (!fuse.IsDone()) throw Standard_Failure("connect: fuse");
    grown = connect_only_face(fuse.Shape());
  }
  // The half-plane on the face's side of the line (m points off the face).
  gp_Vec m = n.Crossed(w).Normalized();
  if (m.Dot(d) < 0.0) m.Reverse();
  Bnd_Box box;
  BRepBndLib::Add(grown, box);
  double x0, y0, z0, x1, y1, z1;
  box.Get(x0, y0, z0, x1, y1, z1);
  const double size = 10.0 * (gp_Pnt(x0, y0, z0).Distance(gp_Pnt(x1, y1, z1)) +
                              q.Distance(gp_Pnt(x0, y0, z0)) + 1.0);
  const gp_Pnt c = ElCLib::Value(ElCLib::Parameter(line, mid), line);
  const gp_Vec ws = w * size, ms = m * size;
  const TopoDS_Face half = connect_polygon_face(
      plane, {c.Translated(-ws), c.Translated(ws), c.Translated(ws - ms), c.Translated(-ws - ms)});
  BRepAlgoAPI_Common common(grown, half);
  if (!common.IsDone()) throw Standard_Failure("connect: common");
  const TopoDS_Face out = connect_only_face(common.Shape());
  if (!BRepCheck_Analyzer(out, true).IsValid()) throw Standard_Failure("connect: invalid");
  return out;
}

}  // namespace
#include "connect_srf_curved.inc"
namespace {
TopoDS_Face connect_candidate(const TopoDS_Shape& a, std::uint32_t edge_a, const TopoDS_Shape& b,
                              std::uint32_t edge_b, bool line_style, std::uint32_t which) {
  exact_shape_budget(a);
  exact_shape_budget(b);
  const TopoDS_Face fa = connect_single_face(a), fb = connect_single_face(b);
  auto edge_of = [](const TopoDS_Shape& s, std::uint32_t i) {
    TopTools_IndexedMapOfShape edges;
    TopExp::MapShapes(s, TopAbs_EDGE, edges);
    if (i >= static_cast<std::uint32_t>(edges.Extent())) throw ConnectSrfRefusal{6};
    return TopoDS::Edge(edges(static_cast<int>(i) + 1));
  };
  const TopoDS_Edge ea = edge_of(a, edge_a), eb = edge_of(b, edge_b);
  auto planar = [](const TopoDS_Face& f) {
    return BRepAdaptor_Surface(f, false).GetType() == GeomAbs_Plane;
  };
  if (!planar(fa) || !planar(fb)) return connect_curved(fa, ea, fb, eb, line_style, which);
  const gp_Pln pa = connect_plane(fa), pb = connect_plane(fb);
  IntAna_QuadQuadGeo meet(pa, pb, 1e-12, Precision::Confusion());
  if (!meet.IsDone() || meet.TypeInter() != IntAna_Line || meet.NbSolutions() != 1)
    throw ConnectSrfRefusal{2};
  const gp_Lin line = meet.Line(1);
  return which == 0 ? connect_one(fa, pa, ea, line) : connect_one(fb, pb, eb, line);
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_connect_srf(
    const std::uint8_t* a, std::size_t a_length, std::uint32_t edge_a, const std::uint8_t* b,
    std::size_t b_length, std::uint32_t edge_b, std::uint32_t line, std::uint32_t which,
    std::uint32_t format,
    std::uint8_t* output, std::size_t capacity, std::size_t* required,
    std::int32_t* reason) noexcept {
  if (a == nullptr || b == nullptr || a_length == 0 || b_length == 0 || required == nullptr ||
      reason == nullptr || line > 1 || which > 1 || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  *reason = 0;
  try {
    const TopoDS_Face out = connect_candidate(deserialize_shape(a, a_length), edge_a,
                                              deserialize_shape(b, b_length), edge_b, line != 0, which);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const ConnectSrfRefusal& r) { *reason = r.reason; return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Test support (BinTools v3 single faces): kind 0 the square z = 0, x and y 0..2; kind 1
// the square x = 3, y 0..2, z 1..3 (square to kind 0, one unit from its x = 2 edge and from
// its plane); kind 2 the square z = 1 (parallel to kind 0); kind 3 a cylinder's side face;
// kind 4 the square x = 1.5, y 0..2, z -1..1 (crossing kind 0).
extern "C" std::int32_t narwhal_occt_adapter_connect_srf_fixture(std::uint32_t kind,
                                                                std::uint8_t* output,
                                                                std::size_t capacity,
                                                                std::size_t* required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr)) return kInvalidArgument;
  *required = 0;
  try {
    TopoDS_Shape shape;
    switch (kind) {
      case 0: shape = BRepBuilderAPI_MakeFace(gp_Pln(gp::XOY()), 0.0, 2.0, 0.0, 2.0).Face(); break;
      case 1:
        shape = connect_polygon_face(gp_Pln(gp_Pnt(3, 0, 0), gp::DX()),
                                     {gp_Pnt(3, 0, 1), gp_Pnt(3, 2, 1), gp_Pnt(3, 2, 3), gp_Pnt(3, 0, 3)});
        break;
      case 2:
        shape = BRepBuilderAPI_MakeFace(gp_Pln(gp_Pnt(0, 0, 1), gp::DZ()), 0.0, 2.0, 0.0, 2.0).Face();
        break;
      case 3: {
        TopExp_Explorer ex(BRepPrimAPI_MakeCylinder(1.0, 2.0).Shape(), TopAbs_FACE);
        for (; ex.More(); ex.Next())
          if (BRepAdaptor_Surface(TopoDS::Face(ex.Current())).GetType() == GeomAbs_Cylinder) break;
        if (!ex.More()) return kKernelFailure;
        shape = ex.Current();
        break;
      }
      case 4:
        shape = connect_polygon_face(gp_Pln(gp_Pnt(1.5, 0, 0), gp::DX()),
                                     {gp_Pnt(1.5, 0, -1), gp_Pnt(1.5, 2, -1), gp_Pnt(1.5, 2, 1),
                                      gp_Pnt(1.5, 0, 1)});
        break;
      default: shape = connect_curved_fixture(kind);
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) {
    return kKernelFailure;
  }
}
