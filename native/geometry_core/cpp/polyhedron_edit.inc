// SPDX-License-Identifier: GPL-3.0-or-later
//
// OURS: exact edits of polysurfaces with planar faces and straight edges (FoldFace,
// SolidPtOn), rebuilt by OCCT from exact points and planes, and RefitTrim (a B-spline refit
// of a surface whose trimmed edge becomes its boundary). Refusals by reason, never facets:
//   1 a curved face, 2 a curved edge, 3 a face that would not stay planar (and is not a
//   four-sided face), 4 the result is not a valid shape, 5 not one closed solid,
//   6 no such face (RefitTrim: not one face), 7 the edge is not trimmed, 9 the wrong number
//   of points, 10..14 FoldFace, 20..25 RefitTrim (see `poly_refit_trim`).
#include <BRepBuilderAPI_MakePolygon.hxx>
#include <BRepTools_WireExplorer.hxx>
#include <BRepTopAdaptor_FClass2d.hxx>
#include <GeomAPI_PointsToBSplineSurface.hxx>
#include <GeomAPI_ProjectPointOnCurve.hxx>
#include <Geom2d_BezierCurve.hxx>
#include <ShapeFix_Face.hxx>
#include <ShapeFix_Shell.hxx>
#include <Geom2d_Line.hxx>
#include <Geom2d_TrimmedCurve.hxx>
#include <GC_MakeCircle.hxx>

namespace {

struct PolyRefusal {
  std::int32_t reason;
};

struct PolyMaps {
  TopTools_IndexedMapOfShape vertices, edges, faces;
  explicit PolyMaps(const TopoDS_Shape& s) {
    TopExp::MapShapes(s, TopAbs_VERTEX, vertices);
    TopExp::MapShapes(s, TopAbs_EDGE, edges);
    TopExp::MapShapes(s, TopAbs_FACE, faces);
  }
};

void put_u32(std::string& o, std::uint32_t v) { o.append(reinterpret_cast<const char*>(&v), 4); }
void put_f64(std::string& o, double v) { o.append(reinterpret_cast<const char*>(&v), 8); }

// The loops of a face (outer first) as 0-based vertex indices in the face's own order.
std::vector<std::vector<int>> poly_loops(const TopoDS_Face& face, const PolyMaps& m) {
  std::vector<std::vector<int>> out;
  const TopoDS_Wire outer = BRepTools::OuterWire(face);
  std::vector<TopoDS_Wire> wires;
  if (!outer.IsNull()) wires.push_back(outer);
  for (TopExp_Explorer w(face, TopAbs_WIRE); w.More(); w.Next())
    if (!w.Current().IsSame(outer)) wires.push_back(TopoDS::Wire(w.Current()));
  for (const TopoDS_Wire& wire : wires) {
    std::vector<int> loop;
    for (BRepTools_WireExplorer e(wire, face); e.More(); e.Next())
      loop.push_back(m.vertices.FindIndex(e.CurrentVertex()) - 1);
    out.push_back(loop);
  }
  return out;
}

bool face_is_plane(const TopoDS_Face& f) {
  return BRepAdaptor_Surface(f, true).GetType() == GeomAbs_Plane;
}

bool edge_is_line(const TopoDS_Edge& e) {
  return BRep_Tool::Degenerated(e) || BRepAdaptor_Curve(e).GetType() == GeomAbs_Line;
}

// The polyhedron description: u32 nv, nv x (x, y, z); u32 ne, ne x (u32 a, u32 b, u32 straight);
// u32 nf, nf x (u32 planar, plane point, outward unit normal (6 f64), u32 loops,
// loops x (u32 n, n x u32 vertex)).
std::string poly_describe(const TopoDS_Shape& shape) {
  const PolyMaps m(shape);
  std::string o;
  put_u32(o, static_cast<std::uint32_t>(m.vertices.Extent()));
  for (int i = 1; i <= m.vertices.Extent(); ++i) {
    const gp_Pnt p = BRep_Tool::Pnt(TopoDS::Vertex(m.vertices(i)));
    put_f64(o, p.X()); put_f64(o, p.Y()); put_f64(o, p.Z());
  }
  put_u32(o, static_cast<std::uint32_t>(m.edges.Extent()));
  for (int i = 1; i <= m.edges.Extent(); ++i) {
    const TopoDS_Edge e = TopoDS::Edge(m.edges(i));
    TopoDS_Vertex a, b;
    TopExp::Vertices(e, a, b);
    put_u32(o, static_cast<std::uint32_t>(m.vertices.FindIndex(a) - 1));
    put_u32(o, static_cast<std::uint32_t>(m.vertices.FindIndex(b) - 1));
    put_u32(o, edge_is_line(e) ? 1u : 0u);
  }
  put_u32(o, static_cast<std::uint32_t>(m.faces.Extent()));
  for (int i = 1; i <= m.faces.Extent(); ++i) {
    const TopoDS_Face f = TopoDS::Face(m.faces(i));
    const bool planar = face_is_plane(f);
    put_u32(o, planar ? 1u : 0u);
    gp_Pnt p(0, 0, 0);
    gp_Dir n(0, 0, 1);
    if (planar) {
      const gp_Pln pl = BRepAdaptor_Surface(f, true).Plane();
      p = pl.Location();
      n = pl.Axis().Direction();
      if (f.Orientation() == TopAbs_REVERSED) n.Reverse();
    }
    for (double v : {p.X(), p.Y(), p.Z(), n.X(), n.Y(), n.Z()}) put_f64(o, v);
    const auto loops = poly_loops(f, m);
    put_u32(o, static_cast<std::uint32_t>(loops.size()));
    for (const auto& l : loops) {
      put_u32(o, static_cast<std::uint32_t>(l.size()));
      for (int v : l) put_u32(o, static_cast<std::uint32_t>(v));
    }
  }
  return o;
}

double poly_scale(const TopoDS_Shape& shape) {
  Bnd_Box box;
  BRepBndLib::Add(shape, box);
  if (box.IsVoid()) return 1.0;
  return std::max(1.0, std::sqrt(box.SquareExtent()));
}

TopoDS_Wire poly_wire(const std::vector<gp_Pnt>& pts) {
  BRepBuilderAPI_MakePolygon poly;
  for (const gp_Pnt& p : pts) poly.Add(p);
  poly.Close();
  if (!poly.IsDone()) throw PolyRefusal{4};
  return poly.Wire();
}

// The solid of `shape` with its vertices at `points` (3 per vertex, MapShapes order): every
// face rebuilt exactly from its corners -- a plane where they stay coplanar, else (four
// corners, `bilinear`) the exact bilinear surface through them. report: [faces changed,
// bilinear faces, volume].
TopoDS_Shape poly_rebuild(const TopoDS_Shape& shape, const double* points, std::size_t count,
                          bool bilinear, double* report) {
  const PolyMaps m(shape);
  if (count != static_cast<std::size_t>(3 * m.vertices.Extent())) throw PolyRefusal{9};
  int solids = 0;
  for (TopExp_Explorer s(shape, TopAbs_SOLID); s.More(); s.Next()) ++solids;
  if (solids != 1 || !inspect_shape(shape).airtight) throw PolyRefusal{5};
  const double scale = poly_scale(shape);
  const double flat = 1e-9 * scale;
  std::vector<gp_Pnt> at(m.vertices.Extent());
  std::vector<bool> moved(m.vertices.Extent());
  for (int i = 0; i < m.vertices.Extent(); ++i) {
    at[i] = gp_Pnt(points[3 * i], points[3 * i + 1], points[3 * i + 2]);
    if (!std::isfinite(points[3 * i]) || !std::isfinite(points[3 * i + 1]) || !std::isfinite(points[3 * i + 2]))
      throw PolyRefusal{4};
    moved[i] = at[i].Distance(BRep_Tool::Pnt(TopoDS::Vertex(m.vertices(i + 1)))) > 0.0;
  }
  for (int i = 1; i <= m.edges.Extent(); ++i)
    if (!edge_is_line(TopoDS::Edge(m.edges(i)))) throw PolyRefusal{2};
  BRepBuilderAPI_Sewing sew(1e-7 * scale);
  int changed = 0, ruled = 0;
  for (int i = 1; i <= m.faces.Extent(); ++i) {
    const TopoDS_Face f = TopoDS::Face(m.faces(i));
    if (!face_is_plane(f)) throw PolyRefusal{1};
    const auto loops = poly_loops(f, m);
    bool any = false;
    for (const auto& l : loops) for (int v : l) any = any || moved[v];
    if (!any) {
      sew.Add(f);
      continue;
    }
    ++changed;
    std::vector<std::vector<gp_Pnt>> pts;
    for (const auto& l : loops) {
      std::vector<gp_Pnt> q;
      for (int v : l) q.push_back(at[v]);
      pts.push_back(q);
    }
    // Newell's normal of the outer loop and the largest distance of any corner from its plane.
    gp_XYZ n(0, 0, 0), c(0, 0, 0);
    const auto& outer = pts.front();
    for (std::size_t k = 0; k < outer.size(); ++k) {
      const gp_XYZ a = outer[k].XYZ(), b = outer[(k + 1) % outer.size()].XYZ();
      n += gp_XYZ((a.Y() - b.Y()) * (a.Z() + b.Z()), (a.Z() - b.Z()) * (a.X() + b.X()),
                  (a.X() - b.X()) * (a.Y() + b.Y()));
      c += a;
    }
    if (n.Modulus() <= flat * flat || outer.size() < 3) throw PolyRefusal{4};
    c /= static_cast<double>(outer.size());
    const gp_Dir dir(n);
    double off = 0.0;
    for (const auto& l : pts) for (const gp_Pnt& p : l) off = std::max(off, std::abs((p.XYZ() - c).Dot(dir.XYZ())));
    TopoDS_Face made;
    if (off <= flat) {
      BRepBuilderAPI_MakeFace mf(gp_Pln(gp_Pnt(c), dir), poly_wire(outer), true);
      for (std::size_t k = 1; k < pts.size(); ++k) mf.Add(TopoDS::Wire(poly_wire(pts[k]).Reversed()));
      if (!mf.IsDone()) throw PolyRefusal{4};
      ShapeFix_Face fix(mf.Face());
      fix.Perform();
      made = fix.Face();
    } else if (bilinear && pts.size() == 1 && outer.size() == 4) {
      TColgp_Array2OfPnt poles(1, 2, 1, 2);
      poles(1, 1) = outer[0]; poles(2, 1) = outer[1]; poles(2, 2) = outer[2]; poles(1, 2) = outer[3];
      TColStd_Array1OfReal knots(1, 2);
      knots(1) = 0.0; knots(2) = 1.0;
      TColStd_Array1OfInteger mults(1, 2);
      mults(1) = 2; mults(2) = 2;
      Handle(Geom_BSplineSurface) s = new Geom_BSplineSurface(poles, knots, knots, mults, mults, 1, 1);
      BRepBuilderAPI_MakeFace mf(s, 0.0, 1.0, 0.0, 1.0, Precision::Confusion());
      if (!mf.IsDone()) throw PolyRefusal{4};
      made = mf.Face();
      ++ruled;
    } else {
      throw PolyRefusal{3};
    }
    sew.Add(made);
  }
  sew.Perform();
  if (sew.NbFreeEdges() != 0 || sew.NbMultipleEdges() != 0) throw PolyRefusal{5};
  TopoDS_Shell shell;
  int shells = 0;
  for (TopExp_Explorer s(sew.SewedShape(), TopAbs_SHELL); s.More(); s.Next()) {
    shell = TopoDS::Shell(s.Current());
    ++shells;
  }
  if (shells != 1) throw PolyRefusal{5};
  ShapeFix_Shell fixshell(shell);
  fixshell.Perform();
  shell = fixshell.Shell();
  BRepBuilderAPI_MakeSolid ms(shell);
  if (!ms.IsDone()) throw PolyRefusal{4};
  TopoDS_Solid solid = ms.Solid();
  BRepLib::OrientClosedSolid(solid);
  if (!BRepCheck_Analyzer(solid).IsValid()) throw PolyRefusal{4};
  const AdapterInspection got = inspect_shape(solid);
  if (!got.airtight) throw PolyRefusal{5};
  if (!(got.volume > 0.0)) throw PolyRefusal{4};
  report[0] = changed;
  report[1] = ruled;
  report[2] = got.volume;
  return solid;
}

// A closed solid built from planar polygon faces (FoldFace about an axis: the Rust side
// splits and folds the face, the topology changes). `params`: nv, nv x (x, y, z), nf, nf x
// (loops, loops x (n, n x vertex)), all as doubles; the outer loop first. Every face is the
// plane through its corners (refused when they are not coplanar). report: [faces, 0, volume].
TopoDS_Shape poly_build(const double* params, std::size_t count, double scale_hint, double* report) {
  std::size_t at = 0;
  const auto next = [&]() -> double {
    if (at >= count) throw PolyRefusal{4};
    return params[at++];
  };
  const auto index = [&](std::size_t limit) -> std::size_t {
    const double v = next();
    if (!(v >= 0.0) || v != std::floor(v) || v >= static_cast<double>(limit)) throw PolyRefusal{4};
    return static_cast<std::size_t>(v);
  };
  const std::size_t nv = index(1u << 24);
  std::vector<gp_Pnt> pts;
  for (std::size_t i = 0; i < nv; ++i) {
    const double x = next(), y = next(), z = next();
    if (!std::isfinite(x) || !std::isfinite(y) || !std::isfinite(z)) throw PolyRefusal{4};
    pts.emplace_back(x, y, z);
  }
  const std::size_t nf = index(1u << 20);
  const double flat = 1e-9 * std::max(1.0, scale_hint);
  BRepBuilderAPI_Sewing sew(1e-7 * std::max(1.0, scale_hint));
  for (std::size_t f = 0; f < nf; ++f) {
    const std::size_t nl = index(1u << 16);
    if (nl == 0) throw PolyRefusal{4};
    std::vector<std::vector<gp_Pnt>> loops;
    for (std::size_t l = 0; l < nl; ++l) {
      const std::size_t n = index(1u << 20);
      std::vector<gp_Pnt> q;
      for (std::size_t k = 0; k < n; ++k) q.push_back(pts[index(nv)]);
      if (q.size() < 3) throw PolyRefusal{4};
      loops.push_back(q);
    }
    gp_XYZ nrm(0, 0, 0), c(0, 0, 0);
    const auto& outer = loops.front();
    for (std::size_t k = 0; k < outer.size(); ++k) {
      const gp_XYZ a = outer[k].XYZ(), b = outer[(k + 1) % outer.size()].XYZ();
      nrm += gp_XYZ((a.Y() - b.Y()) * (a.Z() + b.Z()), (a.Z() - b.Z()) * (a.X() + b.X()),
                    (a.X() - b.X()) * (a.Y() + b.Y()));
      c += a;
    }
    if (nrm.Modulus() <= flat * flat) throw PolyRefusal{4};
    c /= static_cast<double>(outer.size());
    const gp_Dir dir(nrm);
    for (const auto& l : loops)
      for (const gp_Pnt& p : l)
        if (std::abs((p.XYZ() - c).Dot(dir.XYZ())) > flat) throw PolyRefusal{3};
    BRepBuilderAPI_MakeFace mf(gp_Pln(gp_Pnt(c), dir), poly_wire(outer), true);
    for (std::size_t k = 1; k < loops.size(); ++k) mf.Add(TopoDS::Wire(poly_wire(loops[k]).Reversed()));
    if (!mf.IsDone()) throw PolyRefusal{4};
    ShapeFix_Face fix(mf.Face());
    fix.Perform();
    sew.Add(fix.Face());
  }
  sew.Perform();
  if (sew.NbFreeEdges() != 0 || sew.NbMultipleEdges() != 0) throw PolyRefusal{5};
  TopoDS_Shell shell;
  int shells = 0;
  for (TopExp_Explorer s(sew.SewedShape(), TopAbs_SHELL); s.More(); s.Next()) {
    shell = TopoDS::Shell(s.Current());
    ++shells;
  }
  if (shells != 1) throw PolyRefusal{5};
  ShapeFix_Shell fixshell(shell);
  fixshell.Perform();
  shell = fixshell.Shell();
  BRepBuilderAPI_MakeSolid ms(shell);
  if (!ms.IsDone()) throw PolyRefusal{4};
  TopoDS_Solid solid = ms.Solid();
  BRepLib::OrientClosedSolid(solid);
  if (!BRepCheck_Analyzer(solid).IsValid()) throw PolyRefusal{4};
  const AdapterInspection got = inspect_shape(solid);
  if (!got.airtight) throw PolyRefusal{5};
  if (!(got.volume > 0.0)) throw PolyRefusal{4};
  report[0] = static_cast<double>(nf);
  report[1] = 0.0;
  report[2] = got.volume;
  return solid;
}

// RefitTrim (OURS implementation; the behaviour DERIVED from the command's help page): the
// trimmed edge `edge` (0-based, the shape's edge order) of the one face of `source` crosses
// the full range of its surface in V (or U). The surface is FIT again over the kept side
// so that edge becomes its untrimmed boundary: a B-spline surface approximating the
// original within `tolerance` (OCCT GeomAPI_PointsToBSplineSurface, never facets), its
// degree in the fitting direction at least the original's and `degree`. The other side of
// the face must be bounded by the surface's own boundaries only. report: [degree in the
// fitting direction, largest distance between the new and the original edge, new face
// area, largest distance between the new and the original surface].
// Refusals: 4 invalid result, 6 not one face, 7 the edge is not trimmed (a boundary of its
// surface), 10 no such edge, 20 the edge does not cross the full range of U or V, 21 the
// edge turns back, 22 neither (or both) side of the edge is kept, 23 the face has holes,
// 24 the face has other trims, 25 the fit failed.
TopoDS_Shape poly_refit_trim(const TopoDS_Shape& shape, std::uint32_t edge, double tolerance,
                             int degree, double* report) {
  TopTools_IndexedMapOfShape faces, edges;
  TopExp::MapShapes(shape, TopAbs_FACE, faces);
  TopExp::MapShapes(shape, TopAbs_EDGE, edges);
  if (faces.Extent() != 1) throw PolyRefusal{6};
  if (edge >= static_cast<std::uint32_t>(edges.Extent())) throw PolyRefusal{10};
  const TopoDS_Face f = TopoDS::Face(faces(1));
  const TopoDS_Edge e = TopoDS::Edge(edges(static_cast<int>(edge) + 1));
  int wires = 0;
  for (TopExp_Explorer w(f, TopAbs_WIRE); w.More(); w.Next()) ++wires;
  if (wires != 1) throw PolyRefusal{23};
  if (BRep_Tool::Degenerated(e)) throw PolyRefusal{7};
  // The parameter box: the surface's own range, the face's where it is infinite or periodic.
  const Handle(Geom_Surface) s = BRep_Tool::Surface(f);
  double box[4], fb[4];
  s->Bounds(box[0], box[1], box[2], box[3]);
  BRepTools::UVBounds(f, fb[0], fb[1], fb[2], fb[3]);
  for (int k = 0; k < 2; ++k) {
    const bool periodic = k == 0 ? s->IsUPeriodic() : s->IsVPeriodic();
    if (periodic || Precision::IsInfinite(box[2 * k]) || Precision::IsInfinite(box[2 * k + 1])) {
      box[2 * k] = fb[2 * k];
      box[2 * k + 1] = fb[2 * k + 1];
    }
  }
  double a = 0.0, b = 0.0;
  const Handle(Geom2d_Curve) pc = BRep_Tool::CurveOnSurface(e, f, a, b);
  if (pc.IsNull()) throw PolyRefusal{10};
  const auto at = [](const gp_Pnt2d& p, int k) { return k == 0 ? p.X() : p.Y(); };
  const auto eps = [&](int k) { return 1e-6 * std::max(1.0, box[2 * k + 1] - box[2 * k]); };
  const int n = 256;
  std::vector<gp_Pnt2d> uv;
  for (int k = 0; k <= n; ++k) uv.push_back(pc->Value(a + (b - a) * k / n));
  // The edge lying on a boundary of the parameter box is not a trim.
  for (int k = 0; k < 2; ++k)
    for (double bound : {box[2 * k], box[2 * k + 1]})
      if (std::all_of(uv.begin(), uv.end(), [&](const gp_Pnt2d& p) { return std::abs(at(p, k) - bound) <= eps(k); }))
        throw PolyRefusal{7};
  // cross: the direction the edge crosses in full; fit (the other): the fitting direction.
  int cross = -1;
  for (int k : {1, 0}) {
    const double lo = std::min(at(uv.front(), k), at(uv.back(), k));
    const double hi = std::max(at(uv.front(), k), at(uv.back(), k));
    if (std::abs(lo - box[2 * k]) <= eps(k) && std::abs(hi - box[2 * k + 1]) <= eps(k)) {
      cross = k;
      break;
    }
  }
  if (cross < 0) throw PolyRefusal{20};
  const int fit = 1 - cross;
  const double sign = at(uv.back(), cross) > at(uv.front(), cross) ? 1.0 : -1.0;
  for (int k = 1; k <= n; ++k)
    if (!(sign * (at(uv[k], cross) - at(uv[k - 1], cross)) > 0.0)) throw PolyRefusal{21};
  // g(w): the edge's fit-direction parameter where it crosses `cross` = w (bisection: monotone).
  const auto g = [&](double w) {
    double lo = a, hi = b;
    for (int it = 0; it < 80; ++it) {
      const double m = 0.5 * (lo + hi);
      if (sign * (at(pc->Value(m), cross) - w) < 0.0) lo = m; else hi = m;
    }
    return at(pc->Value(0.5 * (lo + hi)), fit);
  };
  const double c0 = box[2 * cross], c1 = box[2 * cross + 1];
  const double f0 = box[2 * fit], f1 = box[2 * fit + 1];
  // The kept side: the face classifier just either side of the edge, halfway across.
  BRepTopAdaptor_FClass2d classify(f, Precision::PConfusion());
  const double wm = 0.5 * (c0 + c1), gm = g(wm), d = 1e-3 * (f1 - f0);
  const auto inside = [&](double fv) {
    const gp_Pnt2d p = fit == 0 ? gp_Pnt2d(fv, wm) : gp_Pnt2d(wm, fv);
    return classify.Perform(p) == TopAbs_IN;
  };
  const bool below = inside(gm - d), above = inside(gm + d);
  if (below == above) throw PolyRefusal{22};
  const double far = above ? f1 : f0;
  // Every other edge lies on the far boundary or the two boundaries the edge runs between.
  for (int i = 1; i <= edges.Extent(); ++i) {
    const TopoDS_Edge o = TopoDS::Edge(edges(i));
    if (o.IsSame(e) || BRep_Tool::Degenerated(o)) continue;
    double oa = 0.0, ob = 0.0;
    const Handle(Geom2d_Curve) oc = BRep_Tool::CurveOnSurface(o, f, oa, ob);
    if (oc.IsNull()) throw PolyRefusal{24};
    bool on = false;
    for (const auto& [k, bound] : {std::pair{fit, far}, std::pair{cross, c0}, std::pair{cross, c1}}) {
      bool all = true;
      for (int j = 0; j <= 32 && all; ++j)
        all = std::abs(at(oc->Value(oa + (ob - oa) * j / 32), k) - bound) <= eps(k);
      on = on || all;
    }
    if (!on) throw PolyRefusal{24};
  }
  // The original surface placed (the face's location) for evaluation and projection.
  TopLoc_Location loc;
  const Handle(Geom_Surface) placed = Handle(Geom_Surface)::DownCast(
      BRep_Tool::Surface(f, loc)->Transformed(loc.Transformation()));
  const Handle(Geom_BSplineSurface) orig = GeomConvert::SurfaceToBSplineSurface(
      new Geom_RectangularTrimmedSurface(placed, box[0], box[1], box[2], box[3]));
  const int base = fit == 0 ? orig->UDegree() : orig->VDegree();
  const int deg_min = std::max(base, degree);
  const auto point = [&](double fv, double w) {
    return fit == 0 ? placed->Value(fv, w) : placed->Value(w, fv);
  };
  // Grid: rows along the fitting direction (new U), columns across (new V).
  const int nf = 25, nc = 49;
  TColgp_Array2OfPnt grid(1, nf, 1, nc);
  for (int j = 1; j <= nc; ++j) {
    const double w = c0 + (c1 - c0) * (j - 1) / (nc - 1);
    const double ge = g(w);
    for (int i = 1; i <= nf; ++i) grid(i, j) = point(ge + (far - ge) * (i - 1) / (nf - 1), w);
  }
  GeomAPI_PointsToBSplineSurface approx;
  // OURS: the fit aims at a tenth of the tolerance, so the sampled deviations between the
  // grid points stay inside it.
  approx.Init(grid, deg_min, std::max(8, deg_min), GeomAbs_C2, 0.1 * tolerance);
  if (!approx.IsDone()) throw PolyRefusal{25};
  const Handle(Geom_BSplineSurface) made = approx.Surface();
  if (made.IsNull()) throw PolyRefusal{25};
  double nu0, nu1, nv0, nv1;
  made->Bounds(nu0, nu1, nv0, nv1);
  // Deviations, sampled between the grid points: the new edge (new U = nu0) from the
  // original edge's exact 3-D curve, and the new surface from the original surface.
  const Handle(Geom_Curve) new_edge = made->UIso(nu0);
  BRepAdaptor_Curve c3(e);
  double edge_dev = 0.0;
  for (int k = 0; k <= 200; ++k) {
    const gp_Pnt p = c3.Value(c3.FirstParameter() + (c3.LastParameter() - c3.FirstParameter()) * k / 200);
    GeomAPI_ProjectPointOnCurve proj(p, new_edge);
    if (proj.NbPoints() == 0) throw PolyRefusal{25};
    edge_dev = std::max(edge_dev, proj.LowerDistance());
  }
  double srf_dev = 0.0;
  for (int i = 0; i < 2 * nf; ++i)
    for (int j = 0; j < 2 * nc; ++j) {
      const gp_Pnt p = made->Value(nu0 + (nu1 - nu0) * (i + 0.5) / (2 * nf), nv0 + (nv1 - nv0) * (j + 0.5) / (2 * nc));
      GeomAPI_ProjectPointOnSurf proj(p, placed, box[0], box[1], box[2], box[3]);
      if (proj.NbPoints() == 0) throw PolyRefusal{25};
      srf_dev = std::max(srf_dev, proj.LowerDistance());
    }
  TopoDS_Face out = BRepBuilderAPI_MakeFace(made, Precision::Confusion()).Face();
  // Keep the original face's side: compare normals halfway across the kept region.
  {
    const double w = wm, fv = 0.5 * (gm + far);
    BRepAdaptor_Surface before(f, true);
    gp_Pnt p;
    gp_Vec du, dv;
    if (fit == 0) before.D1(fv, w, p, du, dv); else before.D1(w, fv, p, du, dv);
    gp_Vec n0 = du.Crossed(dv);
    if (f.Orientation() == TopAbs_REVERSED) n0.Reverse();
    GeomAPI_ProjectPointOnSurf proj(p, made);
    if (proj.NbPoints() == 0) throw PolyRefusal{25};
    double pu, pv;
    proj.LowerDistanceParameters(pu, pv);
    gp_Pnt q;
    gp_Vec eu, ev;
    made->D1(pu, pv, q, eu, ev);
    if (n0.Dot(eu.Crossed(ev)) < 0.0) out.Reverse();
  }
  if (!BRepCheck_Analyzer(out).IsValid()) throw PolyRefusal{4};
  GProp_GProps gp;
  BRepGProp::SurfaceProperties(out, gp);
  report[0] = made->UDegree();
  report[1] = edge_dev;
  report[2] = gp.Mass();
  report[3] = srf_dev;
  return out;
}

// Fixtures 5 and 6 (test support): see `narwhal_occt_adapter_polyhedron_fixture`.
TopoDS_Shape refit_fixture(bool curved) {
  TColgp_Array2OfPnt poles(1, 4, 1, 4);
  for (int i = 1; i <= 4; ++i)
    for (int j = 1; j <= 4; ++j) {
      const double z = curved ? 0.6 * std::sin(1.3 * i) * std::cos(0.9 * j) : 0.0;
      poles(i, j) = gp_Pnt(4.0 * (i - 1) / 3.0, 2.0 * (j - 1) / 3.0, z);
    }
  const Handle(Geom_Surface) s = new Geom_BezierSurface(poles);
  TColgp_Array1OfPnt2d tp(1, 4);
  const double tu[4] = {0.3, 0.5, 0.2, 0.4};
  // Counter-clockwise in (u, v): the trim runs down from v = 1 to v = 0.
  for (int k = 0; k < 4; ++k) tp(k + 1) = gp_Pnt2d(tu[3 - k], (3 - k) / 3.0);
  const Handle(Geom2d_Curve) trim = new Geom2d_BezierCurve(tp);
  const auto line = [&](gp_Pnt2d p, gp_Pnt2d q) {
    return BRepBuilderAPI_MakeEdge(new Geom2d_Line(p, gp_Dir2d(gp_Vec2d(p, q))), s, 0.0, p.Distance(q)).Edge();
  };
  BRepBuilderAPI_MakeWire mw;
  mw.Add(line(gp_Pnt2d(0.3, 0.0), gp_Pnt2d(1.0, 0.0)));
  mw.Add(line(gp_Pnt2d(1.0, 0.0), gp_Pnt2d(1.0, 1.0)));
  mw.Add(line(gp_Pnt2d(1.0, 1.0), gp_Pnt2d(0.4, 1.0)));
  mw.Add(BRepBuilderAPI_MakeEdge(trim, s, 0.0, 1.0).Edge());
  TopoDS_Wire w = mw.Wire();
  BRepLib::BuildCurves3d(w);
  TopoDS_Face face = BRepBuilderAPI_MakeFace(s, w, true).Face();
  ShapeFix_Face fix(face);
  fix.Perform();
  return fix.Face();
}

}  // namespace

// op 0 describe (`params` unused; output is the description, not a shape); op 1 rebuild with
// planes only, op 2 rebuild allowing bilinear four-sided faces (`params`: 3 per vertex);
// op 3 RefitTrim of edge `index`, params [tolerance, degree (0: the surface's own)]. op 5 a solid from
// planar polygons (`poly_build`; `input` gives the scale). report[4].
extern "C" std::int32_t narwhal_occt_adapter_polyhedron_edit(
    const std::uint8_t* input, std::size_t length, std::uint32_t op, std::uint32_t index,
    const double* params, std::size_t param_count, std::uint32_t format, std::uint8_t* output,
    std::size_t capacity, std::size_t* required, double* report, std::int32_t* reason) noexcept {
  if (input == nullptr || length == 0 || required == nullptr || report == nullptr || reason == nullptr ||
      op > 5 || op == 4 || (param_count != 0 && params == nullptr) || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  *reason = 0;
  for (int k = 0; k < 4; ++k) report[k] = 0.0;
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    if (op == 0) return copy_serialized(poly_describe(shape), output, capacity, required);
    TopoDS_Shape out;
    if (op == 3) {
      if (param_count != 2 || !(params[0] > 0.0) || !(params[1] >= 0.0 && params[1] <= 11.0) ||
          params[1] != std::floor(params[1]))
        return kInvalidArgument;
      out = poly_refit_trim(shape, index, params[0], static_cast<int>(params[1]), report);
    } else if (op == 5) {
      out = poly_build(params, param_count, poly_scale(shape), report);
    } else {
      out = poly_rebuild(shape, params, param_count, op == 2, report);
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const PolyRefusal& r) { *reason = r.reason; return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Test support (BinTools v3): kind 0 the box 0..10; 1 a cylinder r 2, h 4; 2 the disc r 2 on
// z = 0 (a plane trimmed by a circle); 3 the untrimmed square z = 0, x and y 0..2; 4 the
// square pyramid base 0..2, apex (1, 1, 2); 5 (6) a curved (flat) bicubic patch, x 0..4,
// y 0..2 over u, v 0..1, trimmed by the Bezier u(v) with poles 0.3 0.5 0.2 0.4 crossing v,
// kept u >= u(v); edges [v = 0, u = 1, v = 1, trim]; flat area is 8 (1 - 0.35) = 5.2.
extern "C" std::int32_t narwhal_occt_adapter_polyhedron_fixture(std::uint32_t kind, std::uint8_t* output,
                                                               std::size_t capacity,
                                                               std::size_t* required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr)) return kInvalidArgument;
  *required = 0;
  try {
    TopoDS_Shape shape;
    switch (kind) {
      case 0: shape = BRepPrimAPI_MakeBox(10.0, 10.0, 10.0).Shape(); break;
      case 1: shape = BRepPrimAPI_MakeCylinder(2.0, 4.0).Shape(); break;
      case 2: {
        const gp_Circ circle(gp::XOY(), 2.0);
        const TopoDS_Wire w = BRepBuilderAPI_MakeWire(BRepBuilderAPI_MakeEdge(circle).Edge()).Wire();
        shape = BRepBuilderAPI_MakeFace(gp_Pln(gp::XOY()), w, true).Face();
        break;
      }
      case 3: shape = BRepBuilderAPI_MakeFace(gp_Pln(gp::XOY()), 0.0, 2.0, 0.0, 2.0).Face(); break;
      case 4: {
        const gp_Pnt b[4] = {gp_Pnt(0, 0, 0), gp_Pnt(2, 0, 0), gp_Pnt(2, 2, 0), gp_Pnt(0, 2, 0)};
        const gp_Pnt apex(1, 1, 2);
        BRepBuilderAPI_Sewing sew(1e-7);
        sew.Add(BRepBuilderAPI_MakeFace(poly_wire({b[0], b[3], b[2], b[1]}), true).Face());
        for (int k = 0; k < 4; ++k)
          sew.Add(BRepBuilderAPI_MakeFace(poly_wire({b[k], b[(k + 1) % 4], apex}), true).Face());
        sew.Perform();
        TopExp_Explorer s(sew.SewedShape(), TopAbs_SHELL);
        if (!s.More()) return kKernelFailure;
        TopoDS_Solid solid = BRepBuilderAPI_MakeSolid(TopoDS::Shell(s.Current())).Solid();
        BRepLib::OrientClosedSolid(solid);
        shape = solid;
        break;
      }
      case 5:
      case 6: shape = refit_fixture(kind == 5); break;
      default: return kInvalidArgument;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) {
    return kKernelFailure;
  }
}
