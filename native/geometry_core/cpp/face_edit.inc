// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: four exact face edits on an OCCT master. Nothing is refit, healed or tessellated:
// every output face is the source's own surface, every output edge the source's own edge.
// * op 1 BORDER: the picked faces' boundary edges (every wire: outer and holes) as one
//   compound of the source's own edges; seam and degenerate edges are skipped, an edge two
//   picked faces share is written once.
// * op 2 UNTRIM: the picked face rebuilt on its own surface over the surface's natural
//   bounds (an infinite direction, as a plane's, keeps the face's current UV range); a face
//   that already covers those bounds with one wire is refused.
// * op 3 MERGE_COPLANAR: ShapeUpgrade_UnifySameDomain restricted to PLANAR faces: every edge
//   and vertex of a non-planar face is kept, so curved faces never merge. Refused when
//   nothing merged, a curved face changed, or the result is invalid or less closed.
// * op 5 UNTRIM_LOOP: the loop of the picked EDGE (0-based edge order) removed from its one
//   face (on a polysurface: only a loop no other face shares an edge or, for the outer loop,
//   a vertex of; that face is replaced in place); op 6 LOOP_EDGES: that loop as a compound
//   of edges (see below).
// * op 4 REMOVE_HOLES: the holes (inner wires) of the picked faces -- all faces when none
//   are picked -- whose loop length is at most `limit` (`limit <= 0`: every hole). A hole
//   with no wall is dropped from its face; a hole with walls (a drilled or blind hole in a
//   solid) has its wall faces removed by BRepAlgoAPI_Defeaturing, the neighbours extended
//   over it exactly. Refused when nothing qualifies, a "hole" reaches back to its face's
//   outer boundary, or the result is invalid or less closed than the input.
// * op 7 UNROLL (UnrollSrf): each picked face (all when none) developed isometrically into
//   the world XY plane, written as one compound of planar faces laid out side by side along
//   +x from the origin, `limit` apart. Exact: a plane's (u, v) is already isometric; a
//   cylinder's maps (u, v) -> (R u, v) (lines stay lines, other trims become B-splines with
//   the same weights -- an affine map of the poles); a cone's maps to polar coordinates
//   about its apex (rho = slant distance, phi = u |sin a|): its iso-lines become exact
//   radial lines and circular arcs, any other trim is refused. Every other surface is
//   refused (double curvature: sphere, torus; free-form developables: not implemented yet).
//   Each developed face must keep its area (1e-9 relative) and be valid. op 15 UNROLL_JOINED
//   (Explode=No): the same faces kept joined along the edges they shared (see
//   face_edit_unroll_layout); narwhal_occt_adapter_unroll also carries curves and points.
// * op 8 MERGE_PICKED (MergeCoplanarFace): two picked adjacent faces on one plane merged,
//   or (limit > 0) the connected same-plane region of one picked face; see below.
// * op 9 REMOVE_EDGE (RemoveEdge): the picked EDGE (0-based edge order) between two faces on
//   one exact surface removed, the two faces merged into one on that surface; the edges it
//   split at its ends rejoin. op 10 MERGE_ALL_EDGES (MergeAllEdges): every pair of edges
//   that continue each other exactly on the same faces merged; faces untouched. See below.
// * op 11 UNTRIM_OUTER (UntrimBorder): the picked FACE alone with the natural bounds of its
//   surface (as op 2) as its outer loop and all its holes kept, whoever shares its edges;
//   op 12 OUTER_EDGES: that face's outer loop as a compound of the source's own edges.
// * op 13 UNJOIN_EDGES (UnjoinEdge): each picked EDGE (0-based edge order) shared by two faces
//   is split into two naked edges, one per face; every surface, curve and trim is kept. A
//   solid becomes its open shell. See below.
#include <BRepAlgoAPI_Common.hxx>
#include <BRepAlgoAPI_Splitter.hxx>
#include <ElSLib.hxx>
#include <gp_Pln.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <vector>
#include <BRepAlgoAPI_Defeaturing.hxx>
#include <BRepPrimAPI_MakeSphere.hxx>
#include <gp_Cone.hxx>
#include <gp_Sphere.hxx>
#include <gp_Torus.hxx>
#include <Geom2dConvert.hxx>
#include <GeomAPI.hxx>
#include <Geom2d_BezierCurve.hxx>
#include <Geom2d_Ellipse.hxx>
#include <Geom2d_Circle.hxx>
#include <Geom_BSplineSurface.hxx>
#include <TColgp_Array2OfPnt.hxx>
#include <TColStd_Array1OfReal.hxx>
#include <TColStd_Array1OfInteger.hxx>
#include <BRepLib.hxx>
#include <Geom2d_TrimmedCurve.hxx>
#include <ShapeBuild_Edge.hxx>
#include <TopTools_MapOfShape.hxx>
#include <TopoDS_Iterator.hxx>
#include <gp.hxx>

namespace {
struct FaceEditRefusal {};

bool face_edit_planar(const TopoDS_Face& face) {
  return BRepAdaptor_Surface(face, false).GetType() == GeomAbs_Plane;
}

double face_edit_area(const TopoDS_Shape& face) {
  GProp_GProps props;
  BRepGProp::SurfaceProperties(face, props);
  return props.Mass();
}

double face_edit_length(const TopoDS_Shape& wire) {
  GProp_GProps props;
  BRepGProp::LinearProperties(wire, props);
  return props.Mass();
}

// Edges bounding exactly one face (an airtight solid has none).
int face_edit_free_edges(const TopoDS_Shape& shape) {
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndUniqueAncestors(shape, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  int free = 0;
  for (int i = 1; i <= edge_faces.Extent(); ++i) {
    const TopoDS_Edge& e = TopoDS::Edge(edge_faces.FindKey(i));
    if (!BRep_Tool::Degenerated(e) && edge_faces(i).Extent() == 1) ++free;
  }
  return free;
}

bool face_edit_has_edge(const TopoDS_Shape& wire, const TopoDS_Shape& edge) {
  for (TopExp_Explorer ex(wire, TopAbs_EDGE); ex.More(); ex.Next())
    if (ex.Current().IsSame(edge)) return true;
  return false;
}

std::vector<std::uint32_t> face_edit_picks(const std::uint32_t* picked, std::size_t count,
                                           int faces) {
  std::vector<std::uint32_t> out;
  for (std::size_t i = 0; i < count; ++i) {
    if (picked[i] >= static_cast<std::uint32_t>(faces)) throw FaceEditRefusal{};
    if (std::find(out.begin(), out.end(), picked[i]) != out.end()) throw FaceEditRefusal{};
    out.push_back(picked[i]);
  }
  return out;
}

TopoDS_Shape face_edit_border(const TopTools_IndexedMapOfShape& faces,
                              const std::vector<std::uint32_t>& picks) {
  if (picks.empty()) throw FaceEditRefusal{};
  BRep_Builder builder;
  TopoDS_Compound out;
  builder.MakeCompound(out);
  TopTools_MapOfShape seen;
  int n = 0;
  for (const std::uint32_t k : picks) {
    const TopoDS_Face& face = TopoDS::Face(faces(static_cast<int>(k) + 1));
    for (TopExp_Explorer ex(face, TopAbs_EDGE); ex.More(); ex.Next()) {
      const TopoDS_Edge& edge = TopoDS::Edge(ex.Current());
      if (BRep_Tool::Degenerated(edge) || BRep_Tool::IsClosed(edge, face)) continue;
      if (!seen.Add(edge)) continue;
      builder.Add(out, edge);
      ++n;
    }
  }
  if (n == 0) throw FaceEditRefusal{};
  return out;
}

TopoDS_Shape face_edit_untrim(const TopTools_IndexedMapOfShape& faces,
                              const std::vector<std::uint32_t>& picks) {
  if (picks.size() != 1) throw FaceEditRefusal{};
  const TopoDS_Face& face = TopoDS::Face(faces(static_cast<int>(picks[0]) + 1));
  const Handle(Geom_Surface) surface = BRep_Tool::Surface(face);
  if (surface.IsNull()) throw FaceEditRefusal{};
  double u0, u1, v0, v1, fu0, fu1, fv0, fv1;
  surface->Bounds(u0, u1, v0, v1);
  BRepTools::UVBounds(face, fu0, fu1, fv0, fv1);
  if (Precision::IsInfinite(u0) || Precision::IsInfinite(u1)) { u0 = fu0; u1 = fu1; }
  if (Precision::IsInfinite(v0) || Precision::IsInfinite(v1)) { v0 = fv0; v1 = fv1; }
  BRepBuilderAPI_MakeFace make(surface, u0, u1, v0, v1, Precision::Confusion());
  if (!make.IsDone()) throw FaceEditRefusal{};
  TopoDS_Face out = make.Face();
  if (face.Orientation() == TopAbs_REVERSED) out.Reverse();
  int wires = 0;
  for (TopExp_Explorer ex(face, TopAbs_WIRE); ex.More(); ex.Next()) ++wires;
  const double before = face_edit_area(face), after = face_edit_area(out);
  if (wires == 1 && std::abs(after - before) <= 1e-9 * std::max(1.0, std::abs(after)))
    throw FaceEditRefusal{};  // already untrimmed
  if (!BRepCheck_Analyzer(out, true).IsValid()) throw FaceEditRefusal{};
  return out;
}

// One trim curve of a face mapped into the development plane: `kind` 1 cylinder of
// radius `r`; 2 cone (`apex_rho(v) = sign * (v + r / sin a)`, phi = k u). Null: refused.
Handle(Geom2d_Curve) face_edit_developed(const Handle(Geom2d_Curve)& c, double first,
                                         double last, int kind, double r, double sin_a,
                                         double& f2, double& l2) {
  f2 = first;
  l2 = last;
  Handle(Geom2d_Curve) basis = c;
  while (basis->IsKind(STANDARD_TYPE(Geom2d_TrimmedCurve)))
    basis = Handle(Geom2d_TrimmedCurve)::DownCast(basis)->BasisCurve();
  if (kind == 0) return c;
  if (kind == 1) {
    if (const Handle(Geom2d_Line) line = Handle(Geom2d_Line)::DownCast(basis)) {
      const gp_Pnt2d p = line->Location();
      const gp_Dir2d d = line->Direction();
      const gp_Vec2d v(d.X() * r, d.Y());
      const double speed = v.Magnitude();
      f2 = first * speed;
      l2 = last * speed;
      return new Geom2d_Line(gp_Pnt2d(p.X() * r, p.Y()), gp_Dir2d(v));
    }
    if (!basis->IsKind(STANDARD_TYPE(Geom2d_Circle)) &&
        !basis->IsKind(STANDARD_TYPE(Geom2d_Ellipse)) &&
        !basis->IsKind(STANDARD_TYPE(Geom2d_BSplineCurve)) &&
        !basis->IsKind(STANDARD_TYPE(Geom2d_BezierCurve)))
      return nullptr;
    const Handle(Geom2d_BSplineCurve) bs =
        Geom2dConvert::CurveToBSplineCurve(new Geom2d_TrimmedCurve(c, first, last));
    if (bs.IsNull()) return nullptr;
    for (int i = 1; i <= bs->NbPoles(); ++i) {
      const gp_Pnt2d p = bs->Pole(i);
      bs->SetPole(i, gp_Pnt2d(p.X() * r, p.Y()));
    }
    f2 = bs->FirstParameter();
    l2 = bs->LastParameter();
    return bs;
  }
  // The cone: only iso-lines are exact in the development.
  const Handle(Geom2d_Line) line = Handle(Geom2d_Line)::DownCast(basis);
  if (line.IsNull()) return nullptr;
  const double sign = (sin_a > 0) ? 1.0 : -1.0;
  const double k = -sign * std::abs(sin_a);
  const gp_Pnt2d p = line->Location();
  const gp_Dir2d d = line->Direction();
  const double tol = 1e-12;
  if (std::abs(d.X()) <= tol) {  // u constant: a radial line, unit speed
    const double s = d.Y() > 0 ? 1.0 : -1.0;
    const double phi = k * p.X();
    const double rho0 = sign * (p.Y() + r / sin_a);
    const gp_Dir2d dir(std::cos(phi), std::sin(phi));
    return new Geom2d_Line(gp_Pnt2d(rho0 * dir.X(), rho0 * dir.Y()),
                           gp_Dir2d(sign * s * dir.X(), sign * s * dir.Y()));
  }
  if (std::abs(d.Y()) <= tol) {  // v constant: an arc about the apex
    const double s = d.X() > 0 ? 1.0 : -1.0;
    const double rho = sign * (p.Y() + r / sin_a);
    if (rho <= Precision::Confusion()) return nullptr;
    const double q = (k * s > 0) ? 1.0 : -1.0;
    const gp_Ax22d axes(gp_Pnt2d(0, 0), gp_Dir2d(1, 0), gp_Dir2d(0, q));
    const double t0 = q * k * p.X();
    f2 = t0 + std::abs(k) * first;
    l2 = t0 + std::abs(k) * last;
    return new Geom2d_Circle(axes, rho);
  }
  return nullptr;
}

// One face developed into the XY plane (not yet placed).
TopoDS_Face face_edit_unroll_face(const TopoDS_Face& source_face) {
  const TopoDS_Face face = TopoDS::Face(source_face.Oriented(TopAbs_FORWARD));
  const BRepAdaptor_Surface adaptor(face, false);
  int kind = 0;
  double r = 0, sin_a = 0;
  switch (adaptor.GetType()) {
    case GeomAbs_Plane: kind = 0; break;
    case GeomAbs_Cylinder: kind = 1; r = adaptor.Cylinder().Radius(); break;
    case GeomAbs_Cone:
      kind = 2;
      r = adaptor.Cone().RefRadius();
      sin_a = std::sin(adaptor.Cone().SemiAngle());
      if (std::abs(sin_a) <= 1e-12) throw FaceEditRefusal{};
      break;
    default: throw FaceEditRefusal{};
  }
  const Handle(Geom_Plane) plane = new Geom_Plane(gp::XOY());
  const TopoDS_Wire outer = BRepTools::OuterWire(face);
  if (outer.IsNull()) throw FaceEditRefusal{};
  auto develop = [&](const TopoDS_Wire& wire) {
    BRepBuilderAPI_MakeWire make;
    for (BRepTools_WireExplorer ex(wire, face); ex.More(); ex.Next()) {
      const TopoDS_Edge& e = ex.Current();
      if (BRep_Tool::Degenerated(e)) continue;
      double first, last;
      const Handle(Geom2d_Curve) c = BRep_Tool::CurveOnSurface(e, face, first, last);
      if (c.IsNull()) throw FaceEditRefusal{};
      double f2, l2;
      const Handle(Geom2d_Curve) d = face_edit_developed(c, first, last, kind, r, sin_a, f2, l2);
      if (d.IsNull()) throw FaceEditRefusal{};
      BRepBuilderAPI_MakeEdge edge(d, plane, f2, l2);
      if (!edge.IsDone()) throw FaceEditRefusal{};
      TopoDS_Edge made = edge.Edge();
      BRepLib::BuildCurves3d(made);
      made.Orientation(e.Orientation());
      make.Add(made);
      if (!make.IsDone()) throw FaceEditRefusal{};
    }
    if (!make.IsDone() || !make.Wire().Closed()) throw FaceEditRefusal{};
    return make.Wire();
  };
  BRepBuilderAPI_MakeFace make(plane, develop(outer), true);
  if (!make.IsDone()) throw FaceEditRefusal{};
  for (TopExp_Explorer ex(face, TopAbs_WIRE); ex.More(); ex.Next())
    if (!ex.Current().IsSame(outer)) make.Add(develop(TopoDS::Wire(ex.Current())));
  if (!make.IsDone()) throw FaceEditRefusal{};
  TopoDS_Face out = make.Face();
  BRepLib::BuildCurves3d(out);
  const double before = face_edit_area(face), after = face_edit_area(out);
  if (!(after > 0) || std::abs(after - before) > 1e-9 * std::max(1.0, before) ||
      !BRepCheck_Analyzer(out, true).IsValid())
    throw FaceEditRefusal{};
  return out;
}

// How a developable face's (u, v) maps into its development (see face_edit_developed).
struct UnrollFrame {
  int kind = 0;
  double r = 0, sin_a = 0;
};

UnrollFrame face_edit_unroll_frame(const TopoDS_Face& face) {
  const BRepAdaptor_Surface adaptor(face, false);
  UnrollFrame f;
  switch (adaptor.GetType()) {
    case GeomAbs_Plane: break;
    case GeomAbs_Cylinder: f.kind = 1; f.r = adaptor.Cylinder().Radius(); break;
    case GeomAbs_Cone:
      f.kind = 2;
      f.r = adaptor.Cone().RefRadius();
      f.sin_a = std::sin(adaptor.Cone().SemiAngle());
      break;
    default: throw FaceEditRefusal{};
  }
  return f;
}

// The surface point (u, v) in the development: a plane's (u, v) as is, a cylinder's
// (R u, v), a cone's polar (rho = slant distance from the apex, phi = k u).
gp_Pnt face_edit_unroll_uv(const UnrollFrame& f, double u, double v) {
  if (f.kind == 0) return gp_Pnt(u, v, 0.0);
  if (f.kind == 1) return gp_Pnt(f.r * u, v, 0.0);
  const double sign = (f.sin_a > 0) ? 1.0 : -1.0;
  const double k = -sign * std::abs(f.sin_a);
  const double rho = sign * (v + f.r / f.sin_a);
  return gp_Pnt(rho * std::cos(k * u), rho * std::sin(k * u), 0.0);
}

// The proper rigid motion of the XY plane taking q[i] to p[i] for every sample, or false
// when none does within `tol` (the two developments of the edge differ in shape).
bool face_edit_unroll_match(const std::vector<gp_Pnt>& p, const std::vector<gp_Pnt>& q,
                            double tol, gp_Trsf& out) {
  std::size_t b = 0;
  for (std::size_t i = 1; i < p.size(); ++i)
    if (p[i].Distance(p[0]) > p[b].Distance(p[0])) b = i;
  if (p[b].Distance(p[0]) <= tol) return false;
  const double ap = std::atan2(p[b].Y() - p[0].Y(), p[b].X() - p[0].X());
  const double aq = std::atan2(q[b].Y() - q[0].Y(), q[b].X() - q[0].X());
  gp_Trsf rotate;
  rotate.SetRotation(gp::OZ(), ap - aq);
  const gp_Pnt q0 = q[0].Transformed(rotate);
  gp_Trsf move;
  move.SetTranslation(gp_Vec(q0, p[0]));
  out = move * rotate;
  for (std::size_t i = 0; i < p.size(); ++i)
    if (q[i].Transformed(out).Distance(p[i]) > tol) return false;
  return true;
}

// Which picked face (index into `all`) a point lies on, -1 when none; `uv` its parameters.
int face_edit_unroll_on(const TopTools_IndexedMapOfShape& faces,
                        const std::vector<std::uint32_t>& all, const gp_Pnt& point,
                        double tol, gp_Pnt2d& uv) {
  for (std::size_t k = 0; k < all.size(); ++k) {
    const TopoDS_Face face = TopoDS::Face(faces(static_cast<int>(all[k]) + 1));
    const Handle(Geom_Surface) surface = BRep_Tool::Surface(face);
    GeomAPI_ProjectPointOnSurf project(point, surface);
    if (project.NbPoints() < 1 || project.LowerDistance() > tol) continue;
    double u, v;
    project.LowerDistanceParameters(u, v);
    BRepClass_FaceClassifier inside(face, gp_Pnt2d(u, v), tol);
    if (inside.State() == TopAbs_OUT) continue;
    uv.SetCoord(u, v);
    return static_cast<int>(k);
  }
  return -1;
}

// The curve `c` [first, last] lying on face `face` carried exactly into its development,
// or null (refused) when its development is not exact: on a plane any curve (a rigid
// motion of it); on a cylinder a curve whose trace is straight in (u, v) (a ring, a
// ruling, a helix: a straight line flat); on a cone only a ring (an arc about the apex)
// or a ruling (a radial line).
Handle(Geom_Curve) face_edit_unroll_curve(const TopoDS_Face& face, const UnrollFrame& f,
                                          const Handle(Geom_Curve)& c, double first,
                                          double last, double tol) {
  const Handle(Geom_Surface) surface = BRep_Tool::Surface(face);
  if (f.kind == 0) {
    const Handle(Geom_Plane) plane = Handle(Geom_Plane)::DownCast(surface);
    if (plane.IsNull()) return nullptr;
    gp_Trsf local;
    local.SetTransformation(plane->Position());
    const Handle(Geom_Curve) moved = Handle(Geom_Curve)::DownCast(c->Transformed(local));
    return new Geom_TrimmedCurve(moved, first, last);
  }
  // The curve's trace in (u, v), u unwrapped round a closed surface: it must be one
  // straight segment there (a cylinder: any, a helix included, develops to a line; a cone:
  // only a ring or a ruling develops exactly) -- whatever form the curve has in 3D (a
  // document circle is a rational B-spline).
  const int n = 32;
  std::vector<gp_Pnt2d> uv;
  for (int i = 0; i <= n; ++i) {
    const gp_Pnt p = c->Value(first + (last - first) * i / n);
    GeomAPI_ProjectPointOnSurf project(p, surface);
    if (project.NbPoints() < 1 || project.LowerDistance() > tol) return nullptr;
    double u, v;
    project.LowerDistanceParameters(u, v);
    if (!uv.empty() && surface->IsUPeriodic()) {
      const double period = surface->UPeriod();
      // u continues the way it went (a closed ring ends one period on).
      while (u - uv.back().X() > period / 2) u -= period;
      while (uv.back().X() - u > period / 2) u += period;
    }
    uv.emplace_back(u, v);
  }
  // Straight in the development: for a cylinder that is straight in (R u, v).
  std::vector<gp_Pnt> flat;
  for (const gp_Pnt2d& q : uv) flat.push_back(gp_Pnt(f.kind == 1 ? f.r * q.X() : q.X(), q.Y(), 0));
  const gp_Vec along(flat.front(), flat.back());
  const double length = along.Magnitude();
  if (length <= tol) return nullptr;
  const gp_Dir dir(along);
  double before = -tol;
  for (const gp_Pnt& q : flat) {
    const gp_Vec w(flat.front(), q);
    const double t = w.Dot(dir);
    if (w.Crossed(gp_Vec(dir)).Magnitude() > tol || t < before) return nullptr;
    before = t;
  }
  const gp_Pnt a = face_edit_unroll_uv(f, uv.front().X(), uv.front().Y());
  const gp_Pnt b = face_edit_unroll_uv(f, uv.back().X(), uv.back().Y());
  if (f.kind == 2 && std::abs(uv.front().Y() - uv.back().Y()) <= tol) {
    // A ring of the cone: an arc about the apex (the origin of the development).
    const double rho = gp_Pnt(0, 0, 0).Distance(a);
    if (rho <= tol) return nullptr;
    const double sign = (f.sin_a > 0) ? 1.0 : -1.0;
    const double k = -sign * std::abs(f.sin_a);
    double p0 = k * uv.front().X(), p1 = k * uv.back().X();
    const Handle(Geom_Circle) circle =
        new Geom_Circle(gp_Ax2(gp::Origin(), p1 >= p0 ? gp::DZ() : -gp::DZ(), gp::DX()), rho);
    if (p1 < p0) {
      p0 = -p0;
      p1 = -p1;
    }
    return new Geom_TrimmedCurve(circle, p0, p1);
  }
  if (f.kind == 2 && std::abs(uv.front().X() - uv.back().X()) > tol) return nullptr;
  return new Geom_TrimmedCurve(new Geom_Line(a, gp_Dir(gp_Vec(a, b))), 0.0, a.Distance(b));
}

// op 7 / op 15 UNROLL and the unroll entry (UnrollSrf): the picked faces developed and
// laid out side by side along +x, `gap` apart. `joined` (Explode=No, reference help:
// "re-join along originally joined edges"): a face is attached to an already placed face
// across an edge the two shared in the source whenever the edge's two developments
// coincide under a proper rigid motion (a reversed face developed mirrored, so every
// outward side faces +z), the pieces of each connected set sewn into one shell; faces with
// no such edge stay separate pieces. `carry` (curves, as edges) and `points` lying on a
// picked face go along with it exactly into `carried` (the curves carried, in order; a
// curve on no picked face or not exactly developable is left out) and `points_out` (NaN
// for a point on no picked face).
TopoDS_Shape face_edit_unroll_layout(const TopoDS_Shape& source,
                                     const TopTools_IndexedMapOfShape& faces,
                                     const std::vector<std::uint32_t>& picks, double gap,
                                     bool joined, const TopoDS_Shape* carry,
                                     const std::vector<gp_Pnt>& points, TopoDS_Compound* carried,
                                     std::vector<gp_Pnt>* points_out) {
  std::vector<std::uint32_t> all = picks;
  if (all.empty())
    for (int i = 0; i < faces.Extent(); ++i) all.push_back(static_cast<std::uint32_t>(i));
  const std::size_t n = all.size();
  Bnd_Box whole;
  BRepBndLib::Add(source, whole);
  const double size = whole.IsVoid() ? 1.0 : std::sqrt(whole.SquareExtent());
  const double tol = 1e-7 * std::max(1.0, size);
  std::vector<TopoDS_Face> flat(n);
  std::vector<UnrollFrame> frame(n);
  std::vector<gp_Trsf> local(n);
  std::vector<int> piece(n, -1);
  for (std::size_t k = 0; k < n; ++k) {
    const TopoDS_Face face = TopoDS::Face(faces(static_cast<int>(all[k]) + 1));
    flat[k] = face_edit_unroll_face(face);
    frame[k] = face_edit_unroll_frame(face);
    if (joined && face.Orientation() == TopAbs_REVERSED)
      local[k].SetMirror(gp_Ax2(gp::Origin(), gp::DY()));
  }
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  if (joined) TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  auto slot = [&](const TopoDS_Shape& face) -> int {
    for (std::size_t k = 0; k < n; ++k)
      if (faces(static_cast<int>(all[k]) + 1).IsSame(face)) return static_cast<int>(k);
    return -1;
  };
  // The edge's developed samples on face k, with face k's placement.
  auto samples = [&](const TopoDS_Edge& e, std::size_t k, std::vector<gp_Pnt>& out) {
    const TopoDS_Face face = TopoDS::Face(faces(static_cast<int>(all[k]) + 1));
    double first, last;
    const Handle(Geom2d_Curve) c = BRep_Tool::CurveOnSurface(e, face, first, last);
    if (c.IsNull()) return false;
    out.clear();
    for (int i = 0; i <= 4; ++i) {
      const gp_Pnt2d uv = c->Value(first + (last - first) * i / 4.0);
      out.push_back(face_edit_unroll_uv(frame[k], uv.X(), uv.Y()).Transformed(local[k]));
    }
    return true;
  };
  int pieces = 0;
  for (std::size_t start = 0; start < n; ++start) {
    if (piece[start] >= 0) continue;
    piece[start] = pieces;
    std::vector<std::size_t> queue{start};
    for (std::size_t at = 0; joined && at < queue.size(); ++at) {
      const std::size_t f = queue[at];
      const TopoDS_Face ff = TopoDS::Face(faces(static_cast<int>(all[f]) + 1));
      for (TopExp_Explorer ex(ff, TopAbs_EDGE); ex.More(); ex.Next()) {
        const TopoDS_Edge& e = TopoDS::Edge(ex.Current());
        if (BRep_Tool::Degenerated(e) || BRep_Tool::IsClosed(e, ff)) continue;
        for (TopTools_ListIteratorOfListOfShape it(edge_faces.FindFromKey(e)); it.More();
             it.Next()) {
          const int g = slot(it.Value());
          if (g < 0 || piece[g] >= 0) continue;
          if (BRep_Tool::IsClosed(e, TopoDS::Face(it.Value()))) continue;
          std::vector<gp_Pnt> p, q;
          gp_Trsf move;
          if (!samples(e, f, p) || !samples(e, static_cast<std::size_t>(g), q) ||
              !face_edit_unroll_match(p, q, tol, move))
            continue;
          local[g] = move * local[g];
          piece[g] = pieces;
          queue.push_back(static_cast<std::size_t>(g));
        }
      }
    }
    ++pieces;
  }
  BRep_Builder builder;
  TopoDS_Compound out;
  builder.MakeCompound(out);
  std::vector<gp_Trsf> placed(n);
  double x = 0.0;
  for (int c = 0; c < pieces; ++c) {
    std::vector<std::size_t> members;
    for (std::size_t k = 0; k < n; ++k)
      if (piece[k] == c) members.push_back(k);
    TopoDS_Shape shape;
    if (members.size() == 1) {
      const std::size_t k = members[0];
      shape = BRepBuilderAPI_Transform(flat[k], local[k], true).Shape();
    } else {
      BRepBuilderAPI_Sewing sew(10.0 * tol);
      for (const std::size_t k : members)
        sew.Add(BRepBuilderAPI_Transform(flat[k], local[k], true).Shape());
      sew.Perform();
      shape = sew.SewedShape();
      TopTools_IndexedMapOfShape shells;
      TopExp::MapShapes(shape, TopAbs_SHELL, shells);
      if (shells.Extent() != 1 || count_sub(shape, TopAbs_FACE) != static_cast<int>(members.size()) ||
          !BRepCheck_Analyzer(shape, true).IsValid())
        throw FaceEditRefusal{};
      shape = shells(1);
    }
    Bnd_Box box;
    BRepBndLib::AddOptimal(shape, box, false, false);
    double x0, y0, z0, x1, y1, z1;
    box.Get(x0, y0, z0, x1, y1, z1);
    gp_Trsf move;
    move.SetTranslation(gp_Vec(x - x0, -y0, 0.0));
    builder.Add(out, BRepBuilderAPI_Transform(shape, move, true).Shape());
    for (const std::size_t k : members) placed[k] = move * local[k];
    x += (x1 - x0) + gap;
  }
  if (carried != nullptr) {
    builder.MakeCompound(*carried);
    if (carry != nullptr)
      for (TopExp_Explorer ex(*carry, TopAbs_EDGE); ex.More(); ex.Next()) {
        const TopoDS_Edge& e = TopoDS::Edge(ex.Current());
        double first, last;
        const Handle(Geom_Curve) c = BRep_Tool::Curve(e, first, last);
        if (c.IsNull()) continue;
        int on = -1;
        for (int i = 0; i <= 4; ++i) {
          gp_Pnt2d uv;
          const int k = face_edit_unroll_on(faces, all, c->Value(first + (last - first) * i / 4.0),
                                            10.0 * tol, uv);
          if (k < 0 || (on >= 0 && k != on)) {
            on = -2;
            break;
          }
          on = k;
        }
        if (on < 0) continue;
        const std::size_t k = static_cast<std::size_t>(on);
        Handle(Geom_Curve) d = face_edit_unroll_curve(
            TopoDS::Face(faces(static_cast<int>(all[k]) + 1)), frame[k], c, first, last,
            10.0 * tol);
        if (d.IsNull()) continue;
        d = Handle(Geom_Curve)::DownCast(d->Transformed(placed[k]));
        const Handle(Geom_BSplineCurve) nurbs = GeomConvert::CurveToBSplineCurve(d);
        BRepBuilderAPI_MakeEdge edge(nurbs);
        if (!edge.IsDone()) continue;
        builder.Add(*carried, edge.Edge());
      }
  }
  if (points_out != nullptr) {
    points_out->clear();
    const double nan = std::numeric_limits<double>::quiet_NaN();
    for (const gp_Pnt& p : points) {
      gp_Pnt2d uv;
      const int k = face_edit_unroll_on(faces, all, p, 10.0 * tol, uv);
      points_out->push_back(
          k < 0 ? gp_Pnt(nan, nan, nan)
                : face_edit_unroll_uv(frame[k], uv.X(), uv.Y()).Transformed(placed[k]));
    }
  }
  return out;
}

int face_edit_curved(const TopoDS_Shape& shape) {
  int n = 0;
  for (TopExp_Explorer ex(shape, TopAbs_FACE); ex.More(); ex.Next())
    n += face_edit_planar(TopoDS::Face(ex.Current())) ? 0 : 1;
  return n;
}

TopoDS_Shape face_edit_merge_coplanar(const TopoDS_Shape& source,
                                      const TopTools_IndexedMapOfShape& faces) {
  ShapeUpgrade_UnifySameDomain unify(source, true, true, false);
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  for (int i = 1; i <= edge_faces.Extent(); ++i) {
    bool curved = false;
    for (TopTools_ListIteratorOfListOfShape it(edge_faces(i)); it.More(); it.Next())
      curved = curved || !face_edit_planar(TopoDS::Face(it.Value()));
    if (!curved) continue;
    unify.KeepShape(edge_faces.FindKey(i));
    for (TopExp_Explorer v(edge_faces.FindKey(i), TopAbs_VERTEX); v.More(); v.Next())
      unify.KeepShape(v.Current());
  }
  unify.Build();
  const TopoDS_Shape result = unify.Shape();
  TopTools_IndexedMapOfShape after;
  TopExp::MapShapes(result, TopAbs_FACE, after);
  if (after.Extent() >= faces.Extent() || face_edit_curved(result) != face_edit_curved(source) ||
      !BRepCheck_Analyzer(result, true).IsValid() ||
      face_edit_free_edges(result) > face_edit_free_edges(source))
    throw FaceEditRefusal{};
  return result;
}

TopoDS_Shape face_edit_remove_holes(const TopoDS_Shape& source,
                                    const TopTools_IndexedMapOfShape& faces,
                                    std::vector<std::uint32_t> picks, double limit) {
  if (picks.empty())
    for (int k = 0; k < faces.Extent(); ++k) picks.push_back(static_cast<std::uint32_t>(k));
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  Handle(BRepTools_ReShape) reshape = new BRepTools_ReShape();
  TopTools_IndexedMapOfShape features;
  int removed = 0;
  bool reshaped = false;
  for (const std::uint32_t k : picks) {
    const TopoDS_Face& face = TopoDS::Face(faces(static_cast<int>(k) + 1));
    const TopoDS_Wire outer = BRepTools::OuterWire(face);
    std::vector<TopoDS_Shape> kept;
    bool dropped = false;
    for (TopoDS_Iterator it(face); it.More(); it.Next()) {
      const TopoDS_Shape& wire = it.Value();
      if (wire.ShapeType() != TopAbs_WIRE) continue;
      if (wire.IsSame(outer) ||
          (limit > 0.0 && face_edit_length(wire) > limit * (1.0 + 1e-12) + 1e-12)) {
        kept.push_back(wire);
        continue;
      }
      // The hole's walls: faces across its edges, then onward only across an edge on the
      // next face's OUTER wire (a blind hole's floor), never through another face's hole.
      std::vector<TopoDS_Shape> queue;
      TopTools_MapOfShape seen;
      for (TopExp_Explorer e(wire, TopAbs_EDGE); e.More(); e.Next())
        for (TopTools_ListIteratorOfListOfShape g(edge_faces.FindFromKey(e.Current())); g.More();
             g.Next())
          if (!g.Value().IsSame(face) && seen.Add(g.Value())) queue.push_back(g.Value());
      if (queue.empty()) {
        dropped = true;  // a trim hole: the face simply loses the wire
        ++removed;
        continue;
      }
      for (std::size_t q = 0; q < queue.size(); ++q) {
        const TopoDS_Shape wall = queue[q];
        features.Add(wall);
        for (TopExp_Explorer e(wall, TopAbs_EDGE); e.More(); e.Next()) {
          for (TopTools_ListIteratorOfListOfShape h(edge_faces.FindFromKey(e.Current()));
               h.More(); h.Next()) {
            const TopoDS_Shape& next = h.Value();
            if (next.IsSame(wall) || seen.Contains(next)) continue;
            if (next.IsSame(face)) {
              if (!face_edit_has_edge(wire, e.Current())) throw FaceEditRefusal{};  // a notch
              continue;
            }
            if (!face_edit_has_edge(BRepTools::OuterWire(TopoDS::Face(next)), e.Current()))
              continue;  // through to another face's hole: that face stays
            seen.Add(next);
            queue.push_back(next);
          }
        }
      }
      kept.push_back(wire);  // the defeaturing below closes it
      ++removed;
    }
    if (dropped) {
      TopoDS_Face rebuilt = TopoDS::Face(face.EmptyCopied());
      BRep_Builder builder;
      for (const TopoDS_Shape& w : kept) builder.Add(rebuilt, w);
      reshape->Replace(face, rebuilt);
      reshaped = true;
    }
  }
  if (removed == 0) throw FaceEditRefusal{};
  TopoDS_Shape result = reshaped ? reshape->Apply(source) : source;
  if (features.Extent() > 0) {
    BRepAlgoAPI_Defeaturing defeature;
    defeature.SetShape(result);
    for (int i = 1; i <= features.Extent(); ++i)
      defeature.AddFaceToRemove(reshape->Value(features(i)));
    defeature.SetToFillHistory(false);
    defeature.Build();
    if (!defeature.IsDone() || defeature.HasErrors()) throw FaceEditRefusal{};
    result = defeature.Shape();
  }
  if (result.IsNull() || !BRepCheck_Analyzer(result, true).IsValid() ||
      face_edit_free_edges(result) > face_edit_free_edges(source))
    throw FaceEditRefusal{};
  return result;
}

// The one face bounded by edge `picks[0]` (0-based TopExp::MapShapes(EDGE) order) and the
// wire of that face holding it. A seam, a degenerate edge or an edge two faces share is
// refused: it is not a trim boundary of one surface.
std::pair<TopoDS_Face, TopoDS_Wire> face_edit_loop_of(const TopoDS_Shape& source,
                                                      const std::uint32_t* picked,
                                                      std::size_t count) {
  if (count != 1) throw FaceEditRefusal{};
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  const int k = static_cast<int>(picked[0]) + 1;
  if (picked[0] >= static_cast<std::uint32_t>(edge_faces.Extent())) throw FaceEditRefusal{};
  const TopoDS_Edge& edge = TopoDS::Edge(edge_faces.FindKey(k));
  if (BRep_Tool::Degenerated(edge) || edge_faces(k).Extent() != 1) throw FaceEditRefusal{};
  TopoDS_Face face = TopoDS::Face(edge_faces(k).First());
  if (BRep_Tool::IsClosed(edge, face)) throw FaceEditRefusal{};
  for (TopoDS_Iterator it(face); it.More(); it.Next())
    if (it.Value().ShapeType() == TopAbs_WIRE && face_edit_has_edge(it.Value(), edge))
      return {face, TopoDS::Wire(it.Value())};
  throw FaceEditRefusal{};
}

// `face`, still without a wire as `out`, gets the natural bounds of its surface as its outer
// loop (an infinite direction, as a plane's, keeps the face's current UV range).
void face_edit_add_natural(const TopoDS_Face& face, TopoDS_Face& out) {
  TopLoc_Location loc;
  const Handle(Geom_Surface) surface = BRep_Tool::Surface(face, loc);
  if (surface.IsNull() || !loc.IsIdentity()) throw FaceEditRefusal{};
  double u0, u1, v0, v1, fu0, fu1, fv0, fv1;
  surface->Bounds(u0, u1, v0, v1);
  BRepTools::UVBounds(face, fu0, fu1, fv0, fv1);
  if (Precision::IsInfinite(u0) || Precision::IsInfinite(u1)) { u0 = fu0; u1 = fu1; }
  if (Precision::IsInfinite(v0) || Precision::IsInfinite(v1)) { v0 = fv0; v1 = fv1; }
  BRepBuilderAPI_MakeFace natural(surface, u0, u1, v0, v1, Precision::Confusion());
  if (!natural.IsDone()) throw FaceEditRefusal{};
  TopoDS_Wire bound = BRepTools::OuterWire(natural.Face());
  if (face.Orientation() == TopAbs_REVERSED) bound.Reverse();
  BRep_Builder().Add(out, bound);
}

// The wires of `face` other than `wire` go on `out`, which must then be larger and valid.
void face_edit_keep_others(const TopoDS_Face& face, const TopoDS_Wire& wire, TopoDS_Face& out) {
  BRep_Builder builder;
  for (TopoDS_Iterator it(face); it.More(); it.Next())
    if (it.Value().ShapeType() == TopAbs_WIRE && !it.Value().IsSame(wire))
      builder.Add(out, it.Value());
  const double before = face_edit_area(face), after = face_edit_area(out);
  if (after <= before + 1e-9 * std::max(1.0, std::abs(before))) throw FaceEditRefusal{};
  if (!BRepCheck_Analyzer(out, true).IsValid()) throw FaceEditRefusal{};
}

// op 9 UNTRIM_OUTER: one picked face, on its own.
TopoDS_Shape face_edit_untrim_outer(const TopTools_IndexedMapOfShape& faces,
                                    const std::vector<std::uint32_t>& picks) {
  if (picks.size() != 1) throw FaceEditRefusal{};
  const TopoDS_Face face = TopoDS::Face(faces(static_cast<int>(picks[0]) + 1));
  TopoDS_Face out = TopoDS::Face(face.EmptyCopied());
  face_edit_add_natural(face, out);
  face_edit_keep_others(face, BRepTools::OuterWire(face), out);
  return out;
}

// op 14 RETRIM (RebuildUV ReTrim=Yes): face `picks[0]`'s trim loops, unchanged in (u, v),
// on the surface of face `picks[1]` (an untrimmed face; its surface must have the same
// domain, as a rebuild in place keeps it). Each edge is the old trim's own 2-D curve on the
// new surface, its 3-D curve built from that (BRepLib::BuildCurves3d), so the edges lie on
// the new surface and move off the old edges by at most the two surfaces' same-parameter
// deviation. Refused: seams (a closed surface), a domain change, an invalid result.
TopoDS_Shape face_edit_retrim(const TopTools_IndexedMapOfShape& faces,
                              const std::vector<std::uint32_t>& picks) {
  if (picks.size() != 2 || picks[0] == picks[1]) throw FaceEditRefusal{};
  const TopoDS_Face source = TopoDS::Face(faces(static_cast<int>(picks[0]) + 1));
  const TopoDS_Face face = TopoDS::Face(source.Oriented(TopAbs_FORWARD));
  const TopoDS_Face to = TopoDS::Face(faces(static_cast<int>(picks[1]) + 1));
  TopLoc_Location l0, l1;
  const Handle(Geom_Surface) s0 = BRep_Tool::Surface(face, l0);
  const Handle(Geom_Surface) s1 = BRep_Tool::Surface(to, l1);
  if (s0.IsNull() || s1.IsNull() || !l0.IsIdentity() || !l1.IsIdentity())
    throw FaceEditRefusal{};
  double a[4], b[4];
  s0->Bounds(a[0], a[1], a[2], a[3]);
  s1->Bounds(b[0], b[1], b[2], b[3]);
  for (int i = 0; i < 4; ++i)
    if (Precision::IsInfinite(a[i]) || std::abs(a[i] - b[i]) > 1e-9 * std::max(1.0, std::abs(a[i])))
      throw FaceEditRefusal{};
  auto carry = [&](const TopoDS_Wire& wire) {
    BRepBuilderAPI_MakeWire make;
    for (BRepTools_WireExplorer ex(wire, face); ex.More(); ex.Next()) {
      const TopoDS_Edge& e = ex.Current();
      if (BRep_Tool::Degenerated(e) || BRep_Tool::IsClosed(e, face)) throw FaceEditRefusal{};
      double first, last;
      const Handle(Geom2d_Curve) c = BRep_Tool::CurveOnSurface(e, face, first, last);
      if (c.IsNull()) throw FaceEditRefusal{};
      BRepBuilderAPI_MakeEdge edge(c, s1, first, last);
      if (!edge.IsDone()) throw FaceEditRefusal{};
      TopoDS_Edge made = edge.Edge();
      BRepLib::BuildCurves3d(made);
      made.Orientation(e.Orientation());
      make.Add(made);
      if (!make.IsDone()) throw FaceEditRefusal{};
    }
    return make.Wire();
  };
  const TopoDS_Wire outer = BRepTools::OuterWire(face);
  if (outer.IsNull()) throw FaceEditRefusal{};
  BRepBuilderAPI_MakeFace make(s1, carry(outer), true);
  if (!make.IsDone()) throw FaceEditRefusal{};
  for (TopExp_Explorer ex(face, TopAbs_WIRE); ex.More(); ex.Next())
    if (!ex.Current().IsSame(outer)) make.Add(carry(TopoDS::Wire(ex.Current())));
  if (!make.IsDone()) throw FaceEditRefusal{};
  TopoDS_Face out = make.Face();
  BRepLib::BuildCurves3d(out);
  if (!(face_edit_area(out) > 0) || !BRepCheck_Analyzer(out, true).IsValid())
    throw FaceEditRefusal{};
  out.Orientation(source.Orientation());
  return out;
}

// The edges of `wire` of `face` as a compound, without seams and degenerate edges.
TopoDS_Shape face_edit_wire_edges(const TopoDS_Face& face, const TopoDS_Wire& wire) {
  BRep_Builder builder;
  TopoDS_Compound out;
  builder.MakeCompound(out);
  int n = 0;
  for (TopExp_Explorer ex(wire, TopAbs_EDGE); ex.More(); ex.Next()) {
    const TopoDS_Edge& e = TopoDS::Edge(ex.Current());
    if (BRep_Tool::Degenerated(e) || BRep_Tool::IsClosed(e, face)) continue;
    builder.Add(out, e);
    ++n;
  }
  if (n == 0) throw FaceEditRefusal{};
  return out;
}

// op 10 OUTER_EDGES: the outer loop of one picked face.
TopoDS_Shape face_edit_outer_edges(const TopTools_IndexedMapOfShape& faces,
                                   const std::vector<std::uint32_t>& picks) {
  if (picks.size() != 1) throw FaceEditRefusal{};
  const TopoDS_Face face = TopoDS::Face(faces(static_cast<int>(picks[0]) + 1));
  return face_edit_wire_edges(face, BRepTools::OuterWire(face));
}

// What edge `index` (0-based TopExp::MapShapes(EDGE) order) is to every face it bounds:
// 4 * the face's 0-based index, + 1 on its outer loop, + 2 as a seam or a degenerate edge.
std::vector<std::uint32_t> face_edit_edge_borders(const TopoDS_Shape& source,
                                                  std::uint32_t index) {
  exact_shape_budget(source);
  TopTools_IndexedMapOfShape edges, faces;
  TopExp::MapShapes(source, TopAbs_EDGE, edges);
  TopExp::MapShapes(source, TopAbs_FACE, faces);
  if (index >= static_cast<std::uint32_t>(edges.Extent())) throw FaceEditRefusal{};
  const TopoDS_Edge edge = TopoDS::Edge(edges(static_cast<int>(index) + 1));
  std::vector<std::uint32_t> out;
  for (int i = 1; i <= faces.Extent(); ++i) {
    const TopoDS_Face face = TopoDS::Face(faces(i));
    if (!face_edit_has_edge(face, edge)) continue;
    const bool outer = face_edit_has_edge(BRepTools::OuterWire(face), edge);
    const bool seam = BRep_Tool::Degenerated(edge) || BRep_Tool::IsClosed(edge, face);
    out.push_back(4u * static_cast<std::uint32_t>(i - 1) + (outer ? 1u : 0u) + (seam ? 2u : 0u));
  }
  return out;
}

// op 5 UNTRIM_LOOP: the face of the picked edge without that edge's loop. A hole loop is
// dropped (the face keeps its surface, outer boundary and other holes); the outer loop is
// replaced by the surface's natural bounds (as op 2) and the holes stay. A face that would
// not grow (a natural edge picked) is refused.
TopoDS_Shape face_edit_untrim_loop(const TopoDS_Shape& source, const std::uint32_t* picked,
                                   std::size_t count) {
  const auto [face, wire] = face_edit_loop_of(source, picked, count);
  const TopoDS_Wire outer = BRepTools::OuterWire(face);
  TopoDS_Face out = TopoDS::Face(face.EmptyCopied());
  if (wire.IsSame(outer)) face_edit_add_natural(face, out);
  face_edit_keep_others(face, wire, out);
  TopTools_IndexedMapOfShape all_faces;
  TopExp::MapShapes(source, TopAbs_FACE, all_faces);
  if (all_faces.Extent() == 1) return out;
  // A face of a polysurface: every edge of the removed loop (and, for the outer loop, every
  // vertex of it) must belong to this face alone, so no neighbour loses an edge or a
  // vertex; the face is then replaced in place, all other faces untouched.
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces, vertex_faces;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_VERTEX, TopAbs_FACE, vertex_faces);
  for (TopExp_Explorer ex(wire, TopAbs_EDGE); ex.More(); ex.Next())
    if (edge_faces.FindFromKey(ex.Current()).Extent() != 1) throw FaceEditRefusal{};
  if (wire.IsSame(outer))
    for (TopExp_Explorer ex(wire, TopAbs_VERTEX); ex.More(); ex.Next())
      if (vertex_faces.FindFromKey(ex.Current()).Extent() != 1) throw FaceEditRefusal{};
  Handle(BRepTools_ReShape) reshape = new BRepTools_ReShape();
  reshape->Replace(face, out);
  const TopoDS_Shape result = reshape->Apply(source);
  // No neighbour may lose a shared edge (the picked face may gain free edges of its own:
  // a disk grown to its square bounds).
  auto shared = [](const TopoDS_Shape& s) {
    TopTools_IndexedDataMapOfShapeListOfShape m;
    TopExp::MapShapesAndUniqueAncestors(s, TopAbs_EDGE, TopAbs_FACE, m);
    int n = 0;
    for (int i = 1; i <= m.Extent(); ++i) n += m(i).Extent() > 1;
    return n;
  };
  if (result.IsNull() || !BRepCheck_Analyzer(result, true).IsValid() ||
      shared(result) < shared(source))
    throw FaceEditRefusal{};
  return result;
}

// op 6 LOOP_EDGES: the picked edge's whole loop as a compound of the source's own edges
// (seams and degenerate edges skipped), for Untrim's KeepTrimObjects.
TopoDS_Shape face_edit_loop_edges(const TopoDS_Shape& source, const std::uint32_t* picked,
                                  std::size_t count) {
  const auto [face, wire] = face_edit_loop_of(source, picked, count);
  return face_edit_wire_edges(face, wire);
}

// The plane of a planar face, or false.
bool face_edit_plane(const TopoDS_Face& face, gp_Pln& plane) {
  BRepAdaptor_Surface s(face, false);
  if (s.GetType() != GeomAbs_Plane) return false;
  plane = s.Plane();
  return true;
}

// Two planes are one plane (either orientation) within `tol`.
bool face_edit_same_plane(const gp_Pln& a, const gp_Pln& b, double tol) {
  if (!a.Axis().Direction().IsParallel(b.Axis().Direction(), 1e-9)) return false;
  return a.Distance(b.Location()) <= tol && b.Distance(a.Location()) <= tol;
}

// op 8 MERGE_PICKED (MergeCoplanarFace): the picked faces merged into one. `picks` is two
// faces that must be planar, on one plane and share an edge; or (`region`) one face, and
// every planar face on its plane connected to it through shared edges joins. Every edge
// that is not shared by two faces of that set is kept (with its vertices), so nothing
// outside the set changes. The face count must drop by exactly the set size less one: a
// pair on two planes or apart (nothing same-domain to unify) and curved faces are refused,
// as is an invalid or less closed result.
TopoDS_Shape face_edit_merge_picked(const TopoDS_Shape& source,
                                    const TopTools_IndexedMapOfShape& faces,
                                    const std::vector<std::uint32_t>& picks, bool region) {
  if (region ? picks.size() != 1 : picks.size() != 2) throw FaceEditRefusal{};
  const TopoDS_Face first = TopoDS::Face(faces(static_cast<int>(picks[0]) + 1));
  gp_Pln plane;
  if (!face_edit_plane(first, plane)) throw FaceEditRefusal{};
  const double tol = std::max(1e-7, 10.0 * BRep_Tool::Tolerance(first));
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  TopTools_IndexedMapOfShape set;
  set.Add(first);
  auto joins = [&](const TopoDS_Face& f) {
    gp_Pln p;
    return face_edit_plane(f, p) && face_edit_same_plane(plane, p, tol);
  };
  if (region) {
    for (int k = 1; k <= set.Extent(); ++k) {
      for (TopExp_Explorer e(set(k), TopAbs_EDGE); e.More(); e.Next()) {
        const int i = edge_faces.FindIndex(e.Current());
        if (i == 0) continue;
        for (TopTools_ListIteratorOfListOfShape it(edge_faces(i)); it.More(); it.Next())
          if (!set.Contains(it.Value()) && joins(TopoDS::Face(it.Value()))) set.Add(it.Value());
      }
    }
  } else {
    set.Add(faces(static_cast<int>(picks[1]) + 1));
  }
  if (set.Extent() < 2) throw FaceEditRefusal{};
  ShapeUpgrade_UnifySameDomain unify(source, true, true, false);
  for (int i = 1; i <= edge_faces.Extent(); ++i) {
    bool inner = edge_faces(i).Extent() == 2;
    for (TopTools_ListIteratorOfListOfShape it(edge_faces(i)); it.More() && inner; it.Next())
      inner = set.Contains(it.Value());
    if (inner && !BRep_Tool::Degenerated(TopoDS::Edge(edge_faces.FindKey(i)))) continue;
    unify.KeepShape(edge_faces.FindKey(i));
    for (TopExp_Explorer v(edge_faces.FindKey(i), TopAbs_VERTEX); v.More(); v.Next())
      unify.KeepShape(v.Current());
  }
  unify.Build();
  const TopoDS_Shape result = unify.Shape();
  TopTools_IndexedMapOfShape after;
  TopExp::MapShapes(result, TopAbs_FACE, after);
  if (after.Extent() != faces.Extent() - set.Extent() + 1 ||
      face_edit_curved(result) != face_edit_curved(source) ||
      !BRepCheck_Analyzer(result, true).IsValid() ||
      face_edit_free_edges(result) > face_edit_free_edges(source))
    throw FaceEditRefusal{};
  return result;
}


// op 9 REMOVE_EDGE: UnifySameDomain with every edge but the picked one kept and every vertex
// but its two ends kept, so only the two faces it separates can merge (and only when they
// lie on one exact surface: UnifySameDomain merges same-domain faces only). A second pass
// with faces off and every other vertex kept rejoins the edges the removed edge split at its
// ends. The face count must drop by exactly one; a seam, a naked edge, faces on different
// surfaces and an invalid or less closed result are refused.
TopoDS_Shape face_edit_remove_edge(const TopoDS_Shape& source, const std::uint32_t* picked,
                                   std::size_t count) {
  if (count != 1 || picked == nullptr) throw FaceEditRefusal{};
  TopTools_IndexedMapOfShape edges, faces, verts, ends;
  TopExp::MapShapes(source, TopAbs_EDGE, edges);
  TopExp::MapShapes(source, TopAbs_FACE, faces);
  TopExp::MapShapes(source, TopAbs_VERTEX, verts);
  if (picked[0] >= static_cast<std::uint32_t>(edges.Extent())) throw FaceEditRefusal{};
  const TopoDS_Shape gone = edges(static_cast<int>(picked[0]) + 1);
  if (BRep_Tool::Degenerated(TopoDS::Edge(gone))) throw FaceEditRefusal{};
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  if (edge_faces.FindFromKey(gone).Extent() != 2) throw FaceEditRefusal{};
  TopExp::MapShapes(gone, TopAbs_VERTEX, ends);
  ShapeUpgrade_UnifySameDomain unify(source, false, true, false);
  for (int i = 1; i <= edges.Extent(); ++i)
    if (!edges(i).IsSame(gone)) unify.KeepShape(edges(i));
  for (int i = 1; i <= verts.Extent(); ++i)
    if (!ends.Contains(verts(i))) unify.KeepShape(verts(i));
  unify.Build();
  TopoDS_Shape result = unify.Shape();
  if (count_sub(result, TopAbs_FACE) != faces.Extent() - 1) throw FaceEditRefusal{};
  // Rejoin the edges the removed edge's ends split (only at those ends).
  std::vector<gp_Pnt> at;
  for (int i = 1; i <= ends.Extent(); ++i) at.push_back(BRep_Tool::Pnt(TopoDS::Vertex(ends(i))));
  ShapeUpgrade_UnifySameDomain rejoin(result, true, false, false);
  TopTools_IndexedMapOfShape after_verts;
  TopExp::MapShapes(result, TopAbs_VERTEX, after_verts);
  for (int i = 1; i <= after_verts.Extent(); ++i) {
    const TopoDS_Vertex v = TopoDS::Vertex(after_verts(i));
    bool end = false;
    for (const gp_Pnt& p : at)
      end = end || BRep_Tool::Pnt(v).Distance(p) <= std::max(1e-7, BRep_Tool::Tolerance(v));
    if (!end) rejoin.KeepShape(v);
  }
  rejoin.Build();
  result = rejoin.Shape();
  if (count_sub(result, TopAbs_FACE) != faces.Extent() - 1 ||
      face_edit_curved(result) > face_edit_curved(source) ||
      !BRepCheck_Analyzer(result, true).IsValid() ||
      face_edit_free_edges(result) > face_edit_free_edges(source))
    throw FaceEditRefusal{};
  return result;
}

// op 10 MERGE_ALL_EDGES: UnifySameDomain with face unification off: every pair of edges
// that meet at a vertex no third edge uses, bound the same faces and lie on one curve (or
// continue it G1) becomes one edge. Refused when nothing merged, a face changed, or the
// result is invalid or less closed.
TopoDS_Shape face_edit_merge_all_edges(const TopoDS_Shape& source) {
  ShapeUpgrade_UnifySameDomain unify(source, true, false, false);
  unify.Build();
  const TopoDS_Shape result = unify.Shape();
  if (count_sub(result, TopAbs_EDGE) >= count_sub(source, TopAbs_EDGE) ||
      count_sub(result, TopAbs_FACE) != count_sub(source, TopAbs_FACE) ||
      face_edit_curved(result) != face_edit_curved(source) ||
      !BRepCheck_Analyzer(result, true).IsValid() ||
      face_edit_free_edges(result) > face_edit_free_edges(source))
    throw FaceEditRefusal{};
  return result;
}

// op 13 UNJOIN_EDGES: for each picked edge bounding exactly two faces (never a seam or a
// degenerated edge), the second face gets its own copy of the edge -- the same 3-D curve,
// trims (pcurves) and end vertices, so nothing moves -- and the edge becomes naked on both
// sides. A solid comes back as its shell. The free-edge count must rise by exactly two per
// edge and the result must be valid -- which also refuses an edge whose unjoining would cut
// a face loose (BRepCheck_NotConnected: a cylinder's cap hangs on its one rim); otherwise
// refused.
TopoDS_Shape face_edit_unjoin_edges(const TopoDS_Shape& source, const std::uint32_t* picked,
                                    std::size_t count) {
  if (count == 0 || picked == nullptr) throw FaceEditRefusal{};
  TopTools_IndexedMapOfShape edges;
  TopExp::MapShapes(source, TopAbs_EDGE, edges);
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  const std::vector<std::uint32_t> picks = face_edit_picks(picked, count, edges.Extent());
  // Per face that gets new edges, its own reshape.
  std::vector<std::pair<TopoDS_Face, BRepTools_ReShape>> per_face;
  for (std::uint32_t k : picks) {
    const TopoDS_Edge e = TopoDS::Edge(edges(static_cast<int>(k) + 1));
    if (BRep_Tool::Degenerated(e)) throw FaceEditRefusal{};
    const TopTools_ListOfShape& fs = edge_faces.FindFromKey(e);
    if (fs.Extent() != 2) throw FaceEditRefusal{};
    const TopoDS_Face f2 = TopoDS::Face(fs.Last());
    if (BRep_Tool::IsClosed(e, TopoDS::Face(fs.First())) || BRep_Tool::IsClosed(e, f2))
      throw FaceEditRefusal{};
    const TopoDS_Edge copy = TopoDS::Edge(ShapeBuild_Edge().Copy(e, true));
    auto at = std::find_if(per_face.begin(), per_face.end(),
                           [&](const auto& p) { return p.first.IsSame(f2); });
    if (at == per_face.end()) {
      per_face.emplace_back(f2, BRepTools_ReShape());
      at = per_face.end() - 1;
    }
    at->second.Replace(e.Oriented(TopAbs_FORWARD), copy.Oriented(TopAbs_FORWARD));
  }
  BRepTools_ReShape whole;
  for (auto& [face, local] : per_face) {
    const TopoDS_Shape fwd = face.Oriented(TopAbs_FORWARD);
    whole.Replace(fwd, local.Apply(fwd));
  }
  TopoDS_Shape result = whole.Apply(source);
  // A solid opened up is no solid: its shell (or shells, as a compound).
  if (result.ShapeType() == TopAbs_SOLID || result.ShapeType() == TopAbs_COMPSOLID) {
    TopTools_IndexedMapOfShape shells;
    TopExp::MapShapes(result, TopAbs_SHELL, shells);
    if (shells.Extent() == 1) {
      result = shells(1);
    } else {
      BRep_Builder b;
      TopoDS_Compound c;
      b.MakeCompound(c);
      for (int i = 1; i <= shells.Extent(); ++i) b.Add(c, shells(i));
      result = c;
    }
  }
  if (count_sub(result, TopAbs_FACE) != count_sub(source, TopAbs_FACE) ||
      face_edit_free_edges(result) !=
          face_edit_free_edges(source) + 2 * static_cast<int>(picks.size()) ||
      !BRepCheck_Analyzer(result, true).IsValid())
    throw FaceEditRefusal{};
  return result;
}

TopoDS_Shape face_edit_candidate(const TopoDS_Shape& source, std::uint32_t op,
                                 const std::uint32_t* picked, std::size_t count, double limit) {
  exact_shape_budget(source);
  if (op == 5) return face_edit_untrim_loop(source, picked, count);
  if (op == 6) return face_edit_loop_edges(source, picked, count);
  if (op == 9) return face_edit_remove_edge(source, picked, count);
  if (op == 10) return face_edit_merge_all_edges(source);
  if (op == 13) return face_edit_unjoin_edges(source, picked, count);
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(source, TopAbs_FACE, faces);
  if (faces.Extent() == 0) throw FaceEditRefusal{};
  const std::vector<std::uint32_t> picks = face_edit_picks(picked, count, faces.Extent());
  switch (op) {
    case 1: return face_edit_border(faces, picks);
    case 2: return face_edit_untrim(faces, picks);
    case 3: return face_edit_merge_coplanar(source, faces);
    case 4: return face_edit_remove_holes(source, faces, picks, limit);
    case 7:
    case 15:
      return face_edit_unroll_layout(source, faces, picks, limit, op == 15, nullptr, {},
                                     nullptr, nullptr);
    case 8: return face_edit_merge_picked(source, faces, picks, limit > 0.0);
    case 11: return face_edit_untrim_outer(faces, picks);
    case 12: return face_edit_outer_edges(faces, picks);
    case 14: return face_edit_retrim(faces, picks);
    default: throw std::invalid_argument("face edit op");
  }
}

// Edges bounding one face, a seam (an edge its one face uses twice) not counted.
int face_split_open_edges(const TopoDS_Shape& shape) {
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndUniqueAncestors(shape, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  int open = 0;
  for (int i = 1; i <= edge_faces.Extent(); ++i) {
    const TopoDS_Edge& e = TopoDS::Edge(edge_faces.FindKey(i));
    if (BRep_Tool::Degenerated(e) || edge_faces(i).Extent() != 1) continue;
    if (!BRep_Tool::IsClosed(e, TopoDS::Face(edge_faces(i).First()))) ++open;
  }
  return open;
}

// OURS: SplitFace by isocurves. Face `face` (0-based TopExp::MapShapes(TopAbs_FACE) order) of
// the master is split, in place, along the isocurve(s) of its own surface through the point
// nearest `point` on it: direction 0 the U isocurve (constant v), 1 the V isocurve
// (constant u), 2 both. Each tool is the isocurve over the face's UV bounds cut to the face
// (BRepAlgoAPI_Common: so a coplanar neighbour is never cut), and the master is split by
// them with BRepAlgoAPI_Splitter: every piece keeps the face's own surface. Refused
// (FaceEditRefusal) when the point is not on the face, the isocurve does not divide the
// face (a ruling of a closed cylinder side: the face stays one), or the result is invalid
// or less closed than the input (a seam is not an open edge).
TopoDS_Shape face_split_by_tools(const TopoDS_Shape& source,
                                 const TopTools_IndexedMapOfShape& faces,
                                 const TopoDS_Face& face, const TopTools_ListOfShape& tools);

TopoDS_Shape face_split_candidate(const TopoDS_Shape& source, std::uint32_t index,
                                  const gp_Pnt& point, std::uint32_t direction) {
  exact_shape_budget(source);
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(source, TopAbs_FACE, faces);
  if (index >= static_cast<std::uint32_t>(faces.Extent())) throw FaceEditRefusal{};
  const TopoDS_Face face = TopoDS::Face(faces(static_cast<int>(index) + 1));
  const Handle(Geom_Surface) surface = BRep_Tool::Surface(face);
  if (surface.IsNull()) throw FaceEditRefusal{};
  double u0, u1, v0, v1;
  BRepTools::UVBounds(face, u0, u1, v0, v1);
  const double tolerance = std::max(1e-6, BRep_Tool::Tolerance(face) * 10.0);
  GeomAPI_ProjectPointOnSurf project(point, surface, u0, u1, v0, v1);
  if (project.NbPoints() < 1 || project.LowerDistance() > tolerance) throw FaceEditRefusal{};
  double u, v;
  project.LowerDistanceParameters(u, v);
  TopTools_ListOfShape tools;
  auto add = [&](const Handle(Geom_Curve)& iso, double a, double b) {
    BRepBuilderAPI_MakeEdge edge(iso, a, b);
    if (!edge.IsDone()) throw FaceEditRefusal{};
    BRepAlgoAPI_Common inside(edge.Edge(), face);
    if (!inside.IsDone() || inside.HasErrors()) throw FaceEditRefusal{};
    for (TopExp_Explorer e(inside.Shape(), TopAbs_EDGE); e.More(); e.Next())
      tools.Append(e.Current());
  };
  if (direction != 1) add(surface->VIso(v), u0, u1);
  if (direction != 0) add(surface->UIso(u), v0, v1);
  return face_split_by_tools(source, faces, face, tools);
}

// OURS: SplitFace by a drawn polyline (the reference help's default). Every vertex must lie
// on face `index`'s own surface within tolerance, and that surface must be a plane: a
// straight segment then lies on it exactly, so each tool edge is the exact segment cut to
// the face. A segment drawn over a curved face would have to be pulled onto it, which is an
// approximation, so a curved face is refused (FaceEditRefusal) rather than faceted.
TopoDS_Shape face_split_polyline_candidate(const TopoDS_Shape& source, std::uint32_t index,
                                           const std::vector<gp_Pnt>& points) {
  exact_shape_budget(source);
  if (points.size() < 2) throw FaceEditRefusal{};
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(source, TopAbs_FACE, faces);
  if (index >= static_cast<std::uint32_t>(faces.Extent())) throw FaceEditRefusal{};
  const TopoDS_Face face = TopoDS::Face(faces(static_cast<int>(index) + 1));
  BRepAdaptor_Surface adaptor(face, false);
  if (adaptor.GetType() != GeomAbs_Plane) throw FaceEditRefusal{};
  const gp_Pln plane = adaptor.Plane();
  const double tolerance = std::max(1e-6, BRep_Tool::Tolerance(face) * 10.0);
  for (const gp_Pnt& p : points)
    if (plane.Distance(p) > tolerance) throw FaceEditRefusal{};
  TopTools_ListOfShape tools;
  for (std::size_t i = 0; i + 1 < points.size(); ++i) {
    if (points[i].Distance(points[i + 1]) <= tolerance) continue;
    // The segment on the plane exactly: both ends projected onto it.
    double ua, va, ub, vb;
    ElSLib::Parameters(plane, points[i], ua, va);
    ElSLib::Parameters(plane, points[i + 1], ub, vb);
    BRepBuilderAPI_MakeEdge edge(ElSLib::Value(ua, va, plane), ElSLib::Value(ub, vb, plane));
    if (!edge.IsDone()) throw FaceEditRefusal{};
    BRepAlgoAPI_Common inside(edge.Edge(), face);
    if (!inside.IsDone() || inside.HasErrors()) throw FaceEditRefusal{};
    for (TopExp_Explorer e(inside.Shape(), TopAbs_EDGE); e.More(); e.Next())
      tools.Append(e.Current());
  }
  return face_split_by_tools(source, faces, face, tools);
}

// Split `source` by `tools` (edges on `face`) with BRepAlgoAPI_Splitter and check it: the
// face becomes at least two pieces, no other face changes count, and the result stays
// valid and no less closed.
TopoDS_Shape face_split_by_tools(const TopoDS_Shape& source,
                                 const TopTools_IndexedMapOfShape& faces,
                                 const TopoDS_Face& face, const TopTools_ListOfShape& tools) {
  if (tools.IsEmpty()) throw FaceEditRefusal{};
  BRepAlgoAPI_Splitter splitter;
  TopTools_ListOfShape arguments;
  arguments.Append(source);
  splitter.SetArguments(arguments);
  splitter.SetTools(tools);
  splitter.Build();
  if (!splitter.IsDone() || splitter.HasErrors()) throw FaceEditRefusal{};
  int pieces = 0;
  for (TopTools_ListIteratorOfListOfShape it(splitter.Modified(face)); it.More(); it.Next())
    if (it.Value().ShapeType() == TopAbs_FACE) ++pieces;
  TopoDS_Shape result = splitter.Shape();
  // The splitter wraps its one argument's split in a compound.
  if (result.ShapeType() == TopAbs_COMPOUND && source.ShapeType() != TopAbs_COMPOUND) {
    TopoDS_Iterator child(result);
    if (child.More()) {
      const TopoDS_Shape one = child.Value();
      child.Next();
      if (!child.More()) result = one;
    }
  }
  TopTools_IndexedMapOfShape after;
  TopExp::MapShapes(result, TopAbs_FACE, after);
  if (pieces < 2 || after.Extent() != faces.Extent() - 1 + pieces ||
      !BRepCheck_Analyzer(result, true).IsValid() ||
      face_split_open_edges(result) > face_split_open_edges(source))
    throw FaceEditRefusal{};
  return result;
}

// OURS: CutVolume's common part: BRepAlgoAPI_Common of two closed solids (exact; the
// caller measures its volume). No common part is refused (FaceEditRefusal); a failed
// Boolean is a kernel failure.
TopoDS_Shape shape_common_candidate(const TopoDS_Shape& a, const TopoDS_Shape& b) {
  exact_shape_budget(a);
  exact_shape_budget(b);
  BRepAlgoAPI_Common common(a, b);
  if (!common.IsDone() || common.HasErrors()) throw Standard_Failure("common");
  if (!TopExp_Explorer(common.Shape(), TopAbs_FACE).More()) throw FaceEditRefusal{};
  return common.Shape();
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_face_split(
    const std::uint8_t* input, std::size_t length, std::uint32_t face, const double* point,
    std::uint32_t direction, std::uint32_t format, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || point == nullptr || direction > 2 ||
      required == nullptr || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const TopoDS_Shape out = face_split_candidate(deserialize_shape(input, length), face,
                                                  gp_Pnt(point[0], point[1], point[2]),
                                                  direction);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const FaceEditRefusal&) { return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

extern "C" std::int32_t narwhal_occt_adapter_face_split_polyline(
    const std::uint8_t* input, std::size_t length, std::uint32_t face, const double* points,
    std::size_t count, std::uint32_t format, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || points == nullptr || count < 2 || count > 4096 ||
      required == nullptr || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    std::vector<gp_Pnt> pts;
    pts.reserve(count);
    for (std::size_t i = 0; i < count; ++i)
      pts.emplace_back(points[3 * i], points[3 * i + 1], points[3 * i + 2]);
    const TopoDS_Shape out =
        face_split_polyline_candidate(deserialize_shape(input, length), face, pts);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const FaceEditRefusal&) { return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

extern "C" std::int32_t narwhal_occt_adapter_shape_common(
    const std::uint8_t* a, std::size_t a_length, const std::uint8_t* b, std::size_t b_length,
    std::uint32_t format, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  if (a == nullptr || a_length == 0 || b == nullptr || b_length == 0 || required == nullptr ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const TopoDS_Shape out =
        shape_common_candidate(deserialize_shape(a, a_length), deserialize_shape(b, b_length));
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const FaceEditRefusal&) { return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

extern "C" std::int32_t narwhal_occt_adapter_face_edit(
    const std::uint8_t* input, std::size_t length, std::uint32_t op, const std::uint32_t* picked,
    std::size_t count, double limit, std::uint32_t format, std::uint8_t* output,
    std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || required == nullptr || (count != 0 && picked == nullptr) ||
      (capacity != 0 && output == nullptr) || op < 1 || op > 15)
    return kInvalidArgument;
  *required = 0;
  try {
    const TopoDS_Shape out =
        face_edit_candidate(deserialize_shape(input, length), op, picked, count, limit);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const FaceEditRefusal&) { return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// OURS: UnrollSrf with what it carries (see face_edit_unroll_layout): the compound
// [flat result, carried curves] as BinTools at `format`; `points_out` (3 per point, NaN: on
// no picked face) is written when the result fits.
extern "C" std::int32_t narwhal_occt_adapter_unroll(
    const std::uint8_t* input, std::size_t length, const std::uint32_t* picked,
    std::size_t count, const std::uint8_t* carry, std::size_t carry_length,
    const double* points, std::size_t point_count, double gap, std::uint32_t joined,
    std::uint32_t format, std::uint8_t* output, std::size_t capacity, std::size_t* required,
    double* points_out) noexcept {
  if (input == nullptr || length == 0 || required == nullptr || (count != 0 && picked == nullptr) ||
      (carry_length != 0 && carry == nullptr) || (point_count != 0 && points == nullptr) ||
      (point_count != 0 && capacity != 0 && points_out == nullptr) ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const TopoDS_Shape source = deserialize_shape(input, length);
    exact_shape_budget(source);
    TopTools_IndexedMapOfShape faces;
    TopExp::MapShapes(source, TopAbs_FACE, faces);
    if (faces.Extent() == 0) throw FaceEditRefusal{};
    const std::vector<std::uint32_t> picks = face_edit_picks(picked, count, faces.Extent());
    TopoDS_Shape carry_shape;
    if (carry_length != 0) carry_shape = deserialize_shape(carry, carry_length);
    std::vector<gp_Pnt> in;
    for (std::size_t i = 0; i < point_count; ++i)
      in.emplace_back(points[3 * i], points[3 * i + 1], points[3 * i + 2]);
    TopoDS_Compound carried;
    std::vector<gp_Pnt> moved;
    const TopoDS_Shape flat =
        face_edit_unroll_layout(source, faces, picks, gap, joined != 0,
                                carry_length != 0 ? &carry_shape : nullptr, in, &carried, &moved);
    BRep_Builder builder;
    TopoDS_Compound out;
    builder.MakeCompound(out);
    builder.Add(out, flat);
    builder.Add(out, carried);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    const std::int32_t status = copy_serialized(stream.str(), output, capacity, required);
    if (status == kOk)
      for (std::size_t i = 0; i < moved.size(); ++i) {
        points_out[3 * i] = moved[i].X();
        points_out[3 * i + 1] = moved[i].Y();
        points_out[3 * i + 2] = moved[i].Z();
      }
    return status;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const FaceEditRefusal&) { return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// The faces the edge bounds, see `face_edit_edge_borders`; their number goes to `count`.
extern "C" std::int32_t narwhal_occt_adapter_edge_borders(
    const std::uint8_t* input, std::size_t length, std::uint32_t edge, std::uint32_t* output,
    std::size_t capacity, std::size_t* count) noexcept {
  if (input == nullptr || length == 0 || count == nullptr || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *count = 0;
  try {
    const std::vector<std::uint32_t> found =
        face_edit_edge_borders(deserialize_shape(input, length), edge);
    *count = found.size();
    if (found.size() > capacity) return kBufferTooSmall;
    std::copy(found.begin(), found.end(), output);
    return kOk;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const FaceEditRefusal&) { return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// OURS: Silhouette for a parallel view along `d` (camera to target). Every curve is exact:
// * a cylinder's outline: the two rulings where its normal is square to `d`;
// * a cone's: its two generators where the normal is square to `d`;
// * a sphere's: the great circle square to `d`;
// * a torus seen along its axis: the circles of radius R + r and R - r;
// each cut to the face (BRepAlgoAPI_Common of the curve's edge with the face). An edge two
// faces share is an outline edge when, at every sample, one face is toward the camera and
// the other is not (a box's top rim from above). Planes add no outline of their own. Any
// other curved face (a torus seen off its axis, a freeform face) is refused: its outline is
// no analytic curve and a fitted one is not implemented yet.
namespace {
struct SilhouetteRefusal {};

void silhouette_add_cut(BRep_Builder& builder, TopoDS_Compound& out, int& n,
                        const TopoDS_Edge& edge, const TopoDS_Face& face) {
  BRepAlgoAPI_Common common(edge, face);
  if (!common.IsDone() || common.HasErrors()) throw Standard_Failure("silhouette common");
  for (TopExp_Explorer ex(common.Shape(), TopAbs_EDGE); ex.More(); ex.Next()) {
    GProp_GProps props;
    BRepGProp::LinearProperties(ex.Current(), props);
    if (props.Mass() <= Precision::Confusion()) continue;
    builder.Add(out, ex.Current());
    ++n;
  }
}

// The face's normal (toward its outside) dotted with `d` at the edge's parameter `t`.
// With `eye` (a perspective view), the direction is from the eye to the edge's point.
double silhouette_facing(const TopoDS_Edge& edge, const TopoDS_Face& face, double t,
                         const gp_Dir& d, const gp_Pnt* eye) {
  double f, l;
  const Handle(Geom2d_Curve) pc = BRep_Tool::CurveOnSurface(edge, face, f, l);
  if (pc.IsNull()) throw SilhouetteRefusal{};
  const gp_Pnt2d uv = pc->Value(t);
  BRepAdaptor_Surface s(face, false);
  gp_Pnt p;
  gp_Vec du, dv;
  s.D1(uv.X(), uv.Y(), p, du, dv);
  gp_Vec n = du.Crossed(dv);
  if (n.Magnitude() < 1e-12) return 0.0;
  n.Normalize();
  if (face.Orientation() == TopAbs_REVERSED) n.Reverse();
  if (eye != nullptr) {
    const gp_Vec to(*eye, p);
    if (to.Magnitude() < 1e-12) return 0.0;
    return n.Dot(to.Normalized());
  }
  return n.Dot(gp_Vec(d));
}

// `eye` null: a parallel view along `d`. `eye` set: a perspective view from that point (the
// reference help takes the direction from the current view); `d` is then unused.
TopoDS_Shape silhouette_candidate(const TopoDS_Shape& source, const gp_Dir& d,
                                  const gp_Pnt* eye = nullptr) {
  exact_shape_budget(source);
  Bnd_Box box;
  BRepBndLib::Add(source, box);
  if (box.IsVoid()) throw SilhouetteRefusal{};
  const double reach = 2.0 * std::sqrt(box.SquareExtent()) + 1.0;
  const gp_Vec dv(d);
  BRep_Builder builder;
  TopoDS_Compound out;
  builder.MakeCompound(out);
  int n = 0;
  constexpr double kSquare = 1e-12;
  auto line = [&](const gp_Pnt& p, const gp_Dir& a, const TopoDS_Face& face) {
    const double extent = reach + p.Distance(box.CornerMin()) + p.Distance(box.CornerMax());
    silhouette_add_cut(builder, out, n, BRepBuilderAPI_MakeEdge(gp_Lin(p, a), -extent, extent).Edge(),
                       face);
  };
  auto circle = [&](const gp_Pnt& c, const gp_Dir& normal, double r, const TopoDS_Face& face) {
    if (r <= Precision::Confusion()) return;
    silhouette_add_cut(builder, out, n,
                       BRepBuilderAPI_MakeEdge(gp_Circ(gp_Ax2(c, normal), r)).Edge(), face);
  };
  for (TopExp_Explorer ex(source, TopAbs_FACE); ex.More(); ex.Next()) {
    const TopoDS_Face& face = TopoDS::Face(ex.Current());
    BRepAdaptor_Surface s(face, true);
    switch (s.GetType()) {
      case GeomAbs_Plane: break;
      case GeomAbs_Cylinder: {
        const gp_Cylinder c = s.Cylinder();
        const gp_Dir a = c.Axis().Direction();
        if (eye != nullptr) {
          // The two rulings whose tangent planes pass through the eye.
          const gp_Vec w0(c.Location(), *eye);
          const gp_Vec w = w0 - gp_Vec(a) * w0.Dot(gp_Vec(a));
          const double m = w.Magnitude(), r = c.Radius();
          if (m <= r * (1.0 + 1e-12)) break;  // the eye is inside: no outline of its own
          const gp_Dir e(w);
          const gp_Vec across = gp_Vec(a).Crossed(gp_Vec(e));
          const double h = r * std::sqrt(m * m - r * r) / m;
          for (const double k : {1.0, -1.0})
            line(c.Location().Translated(gp_Vec(e) * (r * r / m) + across * (k * h)), a, face);
          break;
        }
        const gp_Vec side = gp_Vec(a).Crossed(dv);
        if (side.Magnitude() < 1e-9) break;  // seen along the axis: the rims are edges
        const gp_Dir e(side);
        for (const double k : {1.0, -1.0})
          line(c.Location().Translated(gp_Vec(e) * (k * c.Radius())), a, face);
        break;
      }
      case GeomAbs_Cone: {
        const gp_Cone c = s.Cone();
        const gp_Dir a = c.Axis().Direction();
        const double alpha = c.SemiAngle();
        // Perspective: a ruling's tangent plane holds the apex, so it is square to the view
        // exactly when it holds the line from the eye to the apex.
        const gp_Vec view = eye != nullptr ? gp_Vec(*eye, c.Apex()) : dv;
        if (view.Magnitude() < 1e-12) break;  // the eye at the apex
        const double along = view.Dot(gp_Vec(a));
        const gp_Vec across = view - gp_Vec(a) * along;
        const double m = across.Magnitude();
        if (m < 1e-9) break;  // seen along the axis
        const double cosphi = std::tan(alpha) * along / m;
        if (std::abs(cosphi) >= 1.0 - kSquare) break;  // no generator square to the view
        const gp_Dir e1(across);
        const gp_Dir e2 = a.Crossed(e1);
        const double sinphi = std::sqrt(1.0 - cosphi * cosphi);
        for (const double k : {1.0, -1.0}) {
          const gp_Vec u = gp_Vec(e1) * cosphi + gp_Vec(e2) * (k * sinphi);
          const gp_Vec g = gp_Vec(a) * std::cos(alpha) + u * std::sin(alpha);
          line(c.Apex(), gp_Dir(g), face);
        }
        break;
      }
      case GeomAbs_Sphere: {
        const gp_Sphere sp = s.Sphere();
        if (eye != nullptr) {
          // The circle where the cone from the eye touches the sphere.
          const gp_Vec w(sp.Location(), *eye);
          const double dist = w.Magnitude(), r = sp.Radius();
          if (dist <= r * (1.0 + 1e-12)) break;  // the eye is inside
          const gp_Dir u(w);
          circle(sp.Location().Translated(gp_Vec(u) * (r * r / dist)), u,
                 r * std::sqrt(dist * dist - r * r) / dist, face);
          break;
        }
        circle(sp.Location(), d, sp.Radius(), face);
        break;
      }
      case GeomAbs_Torus: {
        const gp_Torus t = s.Torus();
        const gp_Dir a = t.Axis().Direction();
        // From an eye point the outline of a torus is no analytic curve.
        if (eye != nullptr) throw SilhouetteRefusal{};
        if (std::abs(std::abs(a.Dot(d)) - 1.0) > 1e-12) throw SilhouetteRefusal{};
        circle(t.Location(), a, t.MajorRadius() + t.MinorRadius(), face);
        circle(t.Location(), a, t.MajorRadius() - t.MinorRadius(), face);
        break;
      }
      default: throw SilhouetteRefusal{};
    }
  }
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  for (int i = 1; i <= edge_faces.Extent(); ++i) {
    const TopoDS_Edge& e = TopoDS::Edge(edge_faces.FindKey(i));
    if (BRep_Tool::Degenerated(e) || edge_faces(i).Extent() != 2) continue;
    const TopoDS_Face& f1 = TopoDS::Face(edge_faces(i).First());
    const TopoDS_Face& f2 = TopoDS::Face(edge_faces(i).Last());
    double first, last;
    BRep_Tool::Range(e, first, last);
    bool outline = true;
    for (int k = 0; k <= 4 && outline; ++k) {
      const double t = first + (last - first) * (0.05 + 0.9 * k / 4.0);
      const double a = silhouette_facing(e, f1, t, d, eye),
                   b = silhouette_facing(e, f2, t, d, eye);
      const bool a_front = a < -1e-9, b_front = b < -1e-9;
      outline = a_front != b_front;
    }
    if (!outline) continue;
    builder.Add(out, e);
    ++n;
  }
  if (n == 0) throw FaceEditRefusal{};
  return out;
}
}  // namespace

// Silhouette (OURS): the outline of `input` (BinTools) for a parallel view along
// `direction[0..3]` as one compound of exact edges, BinTools at `format`. -7: nothing to
// outline; -8 (kSmoothnessCrease reused): a curved face whose outline is no analytic curve.
extern "C" std::int32_t narwhal_occt_adapter_silhouette(
    const std::uint8_t* input, std::size_t length, const double* direction, std::uint32_t format,
    std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || direction == nullptr || required == nullptr ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const gp_Vec v(direction[0], direction[1], direction[2]);
    if (v.Magnitude() < 1e-12) return kInvalidArgument;
    const TopoDS_Shape out = silhouette_candidate(deserialize_shape(input, length), gp_Dir(v));
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const FaceEditRefusal&) { return kPolicyRefused;
  } catch (const SilhouetteRefusal&) { return kSmoothnessCrease;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Silhouette from an eye point (OURS): as above for a perspective view from `eye[0..3]`.
// Same results and refusals; a torus is refused (-8).
extern "C" std::int32_t narwhal_occt_adapter_silhouette_from(
    const std::uint8_t* input, std::size_t length, const double* eye, std::uint32_t format,
    std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || eye == nullptr || required == nullptr ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const gp_Pnt e(eye[0], eye[1], eye[2]);
    const TopoDS_Shape out =
        silhouette_candidate(deserialize_shape(input, length), gp_Dir(0, 0, 1), &e);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const FaceEditRefusal&) { return kPolicyRefused;
  } catch (const SilhouetteRefusal&) { return kSmoothnessCrease;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Test support (BinTools v3):
// kind 0: two 1x1x1 boxes side by side along x, fused WITHOUT unifying (10 faces).
// kind 1: a 4x4 planar square face centred on the origin with a radius-1 round hole.
// kind 2: a 4x4x4 box drilled right through by a radius-1 hole at (2,2) (7 faces).
// kind 3: the 4x4x4 box with a radius-1 blind hole 2 deep from the top (8 faces).
// kind 4: a 10x4x4 box with through holes r=0.5 at (2.5,2) and r=1.5 at (7,2) (8 faces).
// kind 5: two radius-1 cylinders stacked (z 0..2, 2..4), fused without unifying.
// kind 6: kind 0 drilled by a radius-0.25 hole at (0.5,0.5) (11 faces).
// kind 8: a radius-2 sphere at the origin. kind 9: a torus R=5 r=1 about Z at the origin.
// kind 10: a radius-1 cylinder solid on Z, z 0..3. kind 11: a cone, base radius 2 at z=0,
//          apex at (0,0,4). kind 12: a radius-1 disk face on XY with a radius-0.25 hole.
// kind 13: a 3x1x1 box with a slot x 1..2, z 0.5..1 across its top (two top faces apart).
// kind 14: a 2x2x1 L-shaped prism fused (not unified) with the 1x1x1 box in its notch
//          (x, y 1..2): the top is an L face and a square on one plane.
// kind 17: a 2x3x4 box whose top face is split by the line x = 1 (7 faces; RemoveEdge).
// kind 18: a radius-1 disk face on XY with a 0.5x0.5 square hole at its centre.
// kind 19: two triangles sewn along the x axis edge (0,0,0)-(2,0,0): one on XY with its
//          third corner at (1,1,0), one on XZ with its third corner at (1,0,1).
// kind 7: each box of kind 0 drilled by a radius-0.25 hole at (1,0.5) BEFORE the fuse: the
//         wall is several faces on one cylinder (the merge must keep both).
extern "C" std::int32_t narwhal_occt_adapter_face_edit_fixture(std::uint32_t kind,
                                                              std::uint8_t* output,
                                                              std::size_t capacity,
                                                              std::size_t* required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr)) return kInvalidArgument;
  *required = 0;
  try {
    auto fuse = [](const TopoDS_Shape& a, const TopoDS_Shape& b) {
      BRepAlgoAPI_Fuse op(a, b);
      if (!op.IsDone()) throw Standard_Failure("fuse");
      return op.Shape();
    };
    auto cut = [](const TopoDS_Shape& a, const TopoDS_Shape& b) {
      BRepAlgoAPI_Cut op(a, b);
      if (!op.IsDone()) throw Standard_Failure("cut");
      return op.Shape();
    };
    auto drill = [](double x, double y, double r, double z0, double h) {
      return BRepPrimAPI_MakeCylinder(gp_Ax2(gp_Pnt(x, y, z0), gp::DZ()), r, h).Shape();
    };
    auto first = [](const TopoDS_Shape& s, TopAbs_ShapeEnum kind) {
      TopExp_Explorer ex(s, kind);
      if (!ex.More()) throw Standard_Failure("fixture");
      return ex.Current();
    };
    const TopoDS_Shape pair =
        fuse(BRepPrimAPI_MakeBox(1.0, 1.0, 1.0).Shape(),
             BRepPrimAPI_MakeBox(gp_Pnt(1.0, 0.0, 0.0), 1.0, 1.0, 1.0).Shape());
    TopoDS_Shape shape;
    switch (kind) {
      case 0: shape = first(pair, TopAbs_SOLID); break;
      case 1: {
        const TopoDS_Face square =
            BRepBuilderAPI_MakeFace(gp_Pln(gp::XOY()), -2.0, 2.0, -2.0, 2.0).Face();
        shape = first(cut(square, drill(0.0, 0.0, 1.0, -1.0, 2.0)), TopAbs_FACE);
        break;
      }
      case 2:
        shape = first(cut(BRepPrimAPI_MakeBox(4.0, 4.0, 4.0).Shape(), drill(2, 2, 1, -1, 6)),
                      TopAbs_SOLID);
        break;
      case 3:
        shape = first(cut(BRepPrimAPI_MakeBox(4.0, 4.0, 4.0).Shape(), drill(2, 2, 1, 2, 3)),
                      TopAbs_SOLID);
        break;
      case 4:
        shape = first(cut(cut(BRepPrimAPI_MakeBox(10.0, 4.0, 4.0).Shape(),
                              drill(2.5, 2, 0.5, -1, 6)),
                          drill(7, 2, 1.5, -1, 6)),
                      TopAbs_SOLID);
        break;
      case 5:
        shape = first(fuse(drill(0, 0, 1, 0, 2), drill(0, 0, 1, 2, 2)), TopAbs_SOLID);
        break;
      case 6: shape = first(cut(pair, drill(0.5, 0.5, 0.25, -1, 3)), TopAbs_SOLID); break;
      case 7: {
        const TopoDS_Shape hole = drill(1.0, 0.5, 0.25, -1, 3);
        shape = first(fuse(cut(BRepPrimAPI_MakeBox(1.0, 1.0, 1.0).Shape(), hole),
                           cut(BRepPrimAPI_MakeBox(gp_Pnt(1.0, 0.0, 0.0), 1.0, 1.0, 1.0).Shape(), hole)),
                      TopAbs_SOLID);
        break;
      }
      case 8: shape = BRepPrimAPI_MakeSphere(gp_Pnt(0, 0, 0), 2.0).Shape(); break;
      case 9: shape = BRepPrimAPI_MakeTorus(gp_Ax2(gp_Pnt(0, 0, 0), gp::DZ()), 5.0, 1.0).Shape(); break;
      case 10: shape = drill(0, 0, 1, 0, 3); break;
      case 11:
        shape = BRepPrimAPI_MakeCone(gp_Ax2(gp_Pnt(0, 0, 0), gp::DZ()), 2.0, 0.0, 4.0).Shape();
        break;
      case 12: {
        const TopoDS_Face disk = BRepBuilderAPI_MakeFace(
            gp_Pln(gp::XOY()),
            BRepBuilderAPI_MakeWire(
                BRepBuilderAPI_MakeEdge(gp_Circ(gp_Ax2(gp_Pnt(0, 0, 0), gp::DZ()), 1.0)).Edge())
                .Wire())
                                     .Face();
        shape = first(cut(disk, drill(0.0, 0.0, 0.25, -1.0, 2.0)), TopAbs_FACE);
        break;
      }
      case 14: {
        const TopoDS_Shape ell = cut(BRepPrimAPI_MakeBox(2.0, 2.0, 1.0).Shape(),
                                     BRepPrimAPI_MakeBox(gp_Pnt(1.0, 1.0, -1.0), 2.0, 2.0, 3.0).Shape());
        shape = first(fuse(ell, BRepPrimAPI_MakeBox(gp_Pnt(1.0, 1.0, 0.0), 1.0, 1.0, 1.0).Shape()),
                      TopAbs_SOLID);
        break;
      }
      case 13:
        shape = first(cut(BRepPrimAPI_MakeBox(3.0, 1.0, 1.0).Shape(),
                          BRepPrimAPI_MakeBox(gp_Pnt(1.0, -1.0, 0.5), 1.0, 3.0, 1.0).Shape()),
                      TopAbs_SOLID);
        break;
      case 15: {  // a polysurface: the holed square of fixture 1 joined to a plain square
        const TopoDS_Face square =
            BRepBuilderAPI_MakeFace(gp_Pln(gp::XOY()), -2.0, 2.0, -2.0, 2.0).Face();
        const TopoDS_Shape holed = first(cut(square, drill(0.0, 0.0, 1.0, -1.0, 2.0)), TopAbs_FACE);
        BRepBuilderAPI_Sewing sew(1e-7);
        sew.Add(holed);
        sew.Add(BRepBuilderAPI_MakeFace(gp_Pln(gp::XOY()), 2.0, 6.0, -2.0, 2.0).Face());
        sew.Perform();
        shape = sew.SewedShape();
        break;
      }
      case 16: {  // two separate faces: the holed disk of fixture 12 and a far square
        const TopoDS_Face disk = BRepBuilderAPI_MakeFace(
            gp_Pln(gp::XOY()),
            BRepBuilderAPI_MakeWire(
                BRepBuilderAPI_MakeEdge(gp_Circ(gp_Ax2(gp_Pnt(0, 0, 0), gp::DZ()), 1.0)).Edge())
                .Wire())
                                     .Face();
        BRep_Builder b;
        TopoDS_Compound c;
        b.MakeCompound(c);
        b.Add(c, first(cut(disk, drill(0.0, 0.0, 0.25, -1.0, 2.0)), TopAbs_FACE));
        b.Add(c, BRepBuilderAPI_MakeFace(gp_Pln(gp::XOY()), 5.0, 6.0, 0.0, 1.0).Face());
        shape = c;
        break;
      }
      case 17: {  // a 2x3x4 box whose top face is split by the line x=1 (7 faces)
        BOPAlgo_Splitter splitter;
        TopTools_ListOfShape objects, tools;
        objects.Append(BRepPrimAPI_MakeBox(2.0, 3.0, 4.0).Shape());
        tools.Append(BRepBuilderAPI_MakeEdge(gp_Pnt(1, -1, 4), gp_Pnt(1, 4, 4)).Edge());
        splitter.SetArguments(objects);
        splitter.SetTools(tools);
        splitter.Perform();
        if (splitter.HasErrors()) return kKernelFailure;
        shape = first(splitter.Shape(), TopAbs_SOLID);
        break;
      }
      case 18: {
        const TopoDS_Face disk = BRepBuilderAPI_MakeFace(
            gp_Pln(gp::XOY()),
            BRepBuilderAPI_MakeWire(
                BRepBuilderAPI_MakeEdge(gp_Circ(gp_Ax2(gp_Pnt(0, 0, 0), gp::DZ()), 1.0)).Edge())
                .Wire())
                                     .Face();
        shape = first(cut(disk, BRepPrimAPI_MakeBox(gp_Pnt(-0.25, -0.25, -1.0), 0.5, 0.5, 2.0).Shape()),
                      TopAbs_FACE);
        break;
      }
      case 19: {
        auto triangle = [](const gp_Pln& plane, const gp_Pnt& top) {
          BRepBuilderAPI_MakePolygon wire(gp_Pnt(0, 0, 0), gp_Pnt(2, 0, 0), top, true);
          return BRepBuilderAPI_MakeFace(plane, wire.Wire()).Face();
        };
        BRepBuilderAPI_Sewing sew(1e-7);
        sew.Add(triangle(gp_Pln(gp::XOY()), gp_Pnt(1, 1, 0)));
        sew.Add(triangle(gp_Pln(gp::ZOX()), gp_Pnt(1, 0, 1)));
        sew.Perform();
        shape = sew.SewedShape();
        break;
      }
      case 20: {  // a wavy bicubic B-spline face over [0, 9] x [0, 6] with a uv-circle hole
        TColgp_Array2OfPnt poles(1, 5, 1, 4);
        for (int i = 1; i <= 5; ++i)
          for (int j = 1; j <= 4; ++j)
            poles(i, j) = gp_Pnt(9.0 * (i - 1) / 4.0, 6.0 * (j - 1) / 3.0,
                                 0.7 * ((i * 3 + j * 5) % 4));
        TColStd_Array1OfReal uk(1, 3), vk(1, 2);
        TColStd_Array1OfInteger um(1, 3), vm(1, 2);
        uk(1) = 0; uk(2) = 4.5; uk(3) = 9; um(1) = 4; um(2) = 1; um(3) = 4;
        vk(1) = 0; vk(2) = 6; vm(1) = 4; vm(2) = 4;
        const Handle(Geom_BSplineSurface) srf = new Geom_BSplineSurface(poles, uk, vk, um, vm, 3, 3);
        TopoDS_Face face = BRepBuilderAPI_MakeFace(srf, 0, 9, 0, 6, 1e-7).Face();
        const Handle(Geom2d_Circle) c = new Geom2d_Circle(gp_Ax2d(gp_Pnt2d(4.0, 3.0), gp_Dir2d(1, 0)), 1.5);
        TopoDS_Edge e = BRepBuilderAPI_MakeEdge(c, srf).Edge();
        BRepLib::BuildCurves3d(e);
        TopoDS_Wire hole = BRepBuilderAPI_MakeWire(e).Wire();
        hole.Reverse();
        BRepBuilderAPI_MakeFace add(face);
        add.Add(hole);
        shape = add.Face();
        break;
      }
      case 21: {  // the disk of fixture 12 with two holes (r 0.2 at x = -0.5 and x = 0.5)
        const TopoDS_Face disk = BRepBuilderAPI_MakeFace(
            gp_Pln(gp::XOY()),
            BRepBuilderAPI_MakeWire(
                BRepBuilderAPI_MakeEdge(gp_Circ(gp_Ax2(gp_Pnt(0, 0, 0), gp::DZ()), 1.0)).Edge())
                .Wire())
                                     .Face();
        shape = first(cut(cut(disk, drill(-0.5, 0.0, 0.2, -1.0, 2.0)), drill(0.5, 0.0, 0.2, -1.0, 2.0)),
                      TopAbs_FACE);
        break;
      }
      default: return kInvalidArgument;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) {
    return kKernelFailure;
  }
}
