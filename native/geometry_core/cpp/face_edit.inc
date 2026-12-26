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
#include <BRepAlgoAPI_Defeaturing.hxx>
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
  const std::vector<std::uint32_t> picks = face_edit_picks(picked, count, faces.Extent());
  switch (op) {
    case 1: return face_edit_border(faces, picks);
    case 2: return face_edit_untrim(faces, picks);
    case 3: return face_edit_merge_coplanar(source, faces);
    case 4: return face_edit_remove_holes(source, faces, picks, limit);
    default: throw std::invalid_argument("face edit op");
  }
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_face_edit(
    const std::uint8_t* input, std::size_t length, std::uint32_t op, const std::uint32_t* picked,
    std::size_t count, double limit, std::uint32_t format, std::uint8_t* output,
    std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || required == nullptr || (count != 0 && picked == nullptr) ||
      (capacity != 0 && output == nullptr) || op < 1 || op > 4)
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
