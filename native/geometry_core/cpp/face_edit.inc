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
// * op 4 REMOVE_HOLES: the holes (inner wires) of the picked faces -- all faces when none
//   are picked -- whose loop length is at most `limit` (`limit <= 0`: every hole). A hole
//   with no wall is dropped from its face; a hole with walls (a drilled or blind hole in a
//   solid) has its wall faces removed by BRepAlgoAPI_Defeaturing, the neighbours extended
//   over it exactly. Refused when nothing qualifies, a "hole" reaches back to its face's
//   outer boundary, or the result is invalid or less closed than the input.
// * op 5 UNTRIM_LOOP (Untrim): `picked` is {face, edge} (the edge in
//   `TopExp::MapShapes(TopAbs_EDGE)` order): the trim loop of that face holding that edge
//   is removed. A hole's wire is dropped from the face; the outer wire is replaced by the
//   surface's natural bounds (as op 2) with the face's holes kept. `limit > 0.5` writes the
//   removed loop's own edges instead (KeepTrimObjects). Refused: a seam or degenerate edge,
//   an edge another face shares (a joined edge), an edge not on that face, an outer loop
//   already on the natural bounds, or an invalid result.
// * op 6 UNROLL (UnrollSrf): each picked face (all when none) developed isometrically into
//   the world XY plane, written as one compound of planar faces laid out side by side along
//   +x from the origin, `limit` apart. Exact: a plane's (u, v) is already isometric; a
//   cylinder's maps (u, v) -> (R u, v) (lines stay lines, other trims become B-splines with
//   the same weights -- an affine map of the poles); a cone's maps to polar coordinates
//   about its apex (rho = slant distance, phi = u |sin a|): its iso-lines become exact
//   radial lines and circular arcs, any other trim is refused. Every other surface is
//   refused (double curvature: sphere, torus; free-form developables: not implemented yet).
//   Each developed face must keep its area (1e-9 relative) and be valid.
#include <BRepAlgoAPI_Defeaturing.hxx>
#include <Geom2dConvert.hxx>
#include <Geom2d_BezierCurve.hxx>
#include <Geom2d_Ellipse.hxx>
#include <Geom2d_TrimmedCurve.hxx>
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

TopoDS_Shape face_edit_untrim_loop(const TopoDS_Shape& source,
                                   const TopTools_IndexedMapOfShape& faces,
                                   const std::uint32_t* picked, std::size_t count, double limit) {
  if (count != 2) throw FaceEditRefusal{};
  TopTools_IndexedMapOfShape edges;
  TopExp::MapShapes(source, TopAbs_EDGE, edges);
  if (picked[0] >= static_cast<std::uint32_t>(faces.Extent()) ||
      picked[1] >= static_cast<std::uint32_t>(edges.Extent()))
    throw FaceEditRefusal{};
  const TopoDS_Face& face = TopoDS::Face(faces(static_cast<int>(picked[0]) + 1));
  const TopoDS_Edge& edge = TopoDS::Edge(edges(static_cast<int>(picked[1]) + 1));
  if (BRep_Tool::Degenerated(edge) || BRep_Tool::IsClosed(edge, face)) throw FaceEditRefusal{};
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  if (edge_faces.FindFromKey(edge).Extent() != 1) throw FaceEditRefusal{};  // a joined edge
  const TopoDS_Wire outer = BRepTools::OuterWire(face);
  TopoDS_Shape loop;
  for (TopExp_Explorer ex(face, TopAbs_WIRE); ex.More(); ex.Next())
    if (face_edit_has_edge(ex.Current(), edge)) loop = ex.Current();
  if (loop.IsNull()) throw FaceEditRefusal{};
  if (limit > 0.5) {
    BRep_Builder builder;
    TopoDS_Compound out;
    builder.MakeCompound(out);
    int n = 0;
    for (TopExp_Explorer ex(loop, TopAbs_EDGE); ex.More(); ex.Next()) {
      const TopoDS_Edge& e = TopoDS::Edge(ex.Current());
      if (BRep_Tool::Degenerated(e) || BRep_Tool::IsClosed(e, face)) continue;
      builder.Add(out, e);
      ++n;
    }
    if (n == 0) throw FaceEditRefusal{};
    return out;
  }
  BRep_Builder builder;
  TopoDS_Face result;
  if (!loop.IsSame(outer)) {
    result = TopoDS::Face(face.EmptyCopied());
    for (TopExp_Explorer ex(face, TopAbs_WIRE); ex.More(); ex.Next())
      if (!ex.Current().IsSame(loop)) builder.Add(result, ex.Current());
  } else {
    // The natural bounds of the face's own surface, in the face's own frame.
    const TopoDS_Face local = TopoDS::Face(face.Located(TopLoc_Location()).Oriented(TopAbs_FORWARD));
    TopLoc_Location at;
    const Handle(Geom_Surface) surface = BRep_Tool::Surface(local, at);
    if (surface.IsNull() || !at.IsIdentity()) throw FaceEditRefusal{};
    double u0, u1, v0, v1, fu0, fu1, fv0, fv1;
    surface->Bounds(u0, u1, v0, v1);
    BRepTools::UVBounds(local, fu0, fu1, fv0, fv1);
    if (Precision::IsInfinite(u0) || Precision::IsInfinite(u1)) { u0 = fu0; u1 = fu1; }
    if (Precision::IsInfinite(v0) || Precision::IsInfinite(v1)) { v0 = fv0; v1 = fv1; }
    BRepBuilderAPI_MakeFace make(surface, u0, u1, v0, v1, Precision::Confusion());
    if (!make.IsDone()) throw FaceEditRefusal{};
    result = make.Face();
    const TopoDS_Wire local_outer = BRepTools::OuterWire(local);
    for (TopExp_Explorer ex(local, TopAbs_WIRE); ex.More(); ex.Next())
      if (!ex.Current().IsSame(local_outer)) builder.Add(result, ex.Current());
    if (face.Orientation() == TopAbs_REVERSED) result.Reverse();
    result.Location(face.Location());
    if (face_edit_area(result) <= face_edit_area(face) * (1.0 + 1e-9))
      throw FaceEditRefusal{};  // the outer loop is already the natural boundary
  }
  if (!BRepCheck_Analyzer(result, true).IsValid()) throw FaceEditRefusal{};
  return result;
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

TopoDS_Shape face_edit_unroll(const TopTools_IndexedMapOfShape& faces,
                              const std::vector<std::uint32_t>& picks, double gap) {
  std::vector<std::uint32_t> all = picks;
  if (all.empty())
    for (int i = 0; i < faces.Extent(); ++i) all.push_back(static_cast<std::uint32_t>(i));
  BRep_Builder builder;
  TopoDS_Compound out;
  builder.MakeCompound(out);
  double x = 0.0;
  for (const std::uint32_t k : all) {
    const TopoDS_Face face = face_edit_unroll_face(TopoDS::Face(faces(static_cast<int>(k) + 1)));
    Bnd_Box box;
    BRepBndLib::AddOptimal(face, box, false, false);
    double x0, y0, z0, x1, y1, z1;
    box.Get(x0, y0, z0, x1, y1, z1);
    gp_Trsf move;
    move.SetTranslation(gp_Vec(x - x0, -y0, 0.0));
    builder.Add(out, BRepBuilderAPI_Transform(face, move, true).Shape());
    x += (x1 - x0) + gap;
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

TopoDS_Shape face_edit_candidate(const TopoDS_Shape& source, std::uint32_t op,
                                 const std::uint32_t* picked, std::size_t count, double limit) {
  exact_shape_budget(source);
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(source, TopAbs_FACE, faces);
  if (faces.Extent() == 0) throw FaceEditRefusal{};
  if (op == 5) return face_edit_untrim_loop(source, faces, picked, count, limit);
  const std::vector<std::uint32_t> picks = face_edit_picks(picked, count, faces.Extent());
  switch (op) {
    case 1: return face_edit_border(faces, picks);
    case 2: return face_edit_untrim(faces, picks);
    case 3: return face_edit_merge_coplanar(source, faces);
    case 4: return face_edit_remove_holes(source, faces, picks, limit);
    case 6: return face_edit_unroll(faces, picks, limit);
    default: throw std::invalid_argument("face edit op");
  }
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_face_edit(
    const std::uint8_t* input, std::size_t length, std::uint32_t op, const std::uint32_t* picked,
    std::size_t count, double limit, std::uint32_t format, std::uint8_t* output,
    std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || required == nullptr || (count != 0 && picked == nullptr) ||
      (capacity != 0 && output == nullptr) || op < 1 || op > 6)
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

// Test support (BinTools v3):
// kind 0: two 1x1x1 boxes side by side along x, fused WITHOUT unifying (10 faces).
// kind 1: a 4x4 planar square face centred on the origin with a radius-1 round hole.
// kind 2: a 4x4x4 box drilled right through by a radius-1 hole at (2,2) (7 faces).
// kind 3: the 4x4x4 box with a radius-1 blind hole 2 deep from the top (8 faces).
// kind 4: a 10x4x4 box with through holes r=0.5 at (2.5,2) and r=1.5 at (7,2) (8 faces).
// kind 5: two radius-1 cylinders stacked (z 0..2, 2..4), fused without unifying.
// kind 6: kind 0 drilled by a radius-0.25 hole at (0.5,0.5) (11 faces).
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
      default: return kInvalidArgument;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) {
    return kKernelFailure;
  }
}
