// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: FilletSrf (#1588) between two surfaces of any kind (planes, analytic surfaces,
// NURBS, trimmed or untrimmed), exactly through OCCT's rolling-ball fillet.
//
// The two one-face surfaces are intersected by the General Fuse (BRepAlgoAPI_BuilderAlgo),
// so each splits along the exact intersection curve and the pieces share that edge. The
// piece of each surface nearest its pick (the side to keep) is kept; the two form one open
// shell, and BRepFilletAPI_MakeFillet rolls a ball of the radius along their shared edges.
// ChFi3d builds the blend analytically where it can (plane/plane: a CYLINDER; plane and a
// cylinder normal to it: a TORUS), else as an exact-to-tolerance BSpline -- never facets.
// The kept pieces come back trimmed at the contact curves.
//
// Output (a compound): Join -- one child, the filleted shell (one polysurface). Else
// Trim -- children [trimmed first, trimmed second, fillet]; no Trim -- [fillet]. A fillet
// of more than one face is one shell. Refusals set `*reason`: a surface is not one face
// (11 the first, 12 the second), 3 the surfaces do not meet, 4 the fillet
// failed (radius too large for the corner, or tangent surfaces).
#include <BRepAlgoAPI_BuilderAlgo.hxx>
namespace {
struct SurfaceFilletRefusal {
  std::int32_t reason;
};

TopoDS_Face fillet_only_face(const TopoDS_Shape& shape, const std::int32_t which) {
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(shape, TopAbs_FACE, faces);
  if (faces.Extent() != 1) throw SurfaceFilletRefusal{10 + which};
  return TopoDS::Face(faces(1));
}

double fillet_distance(const gp_Pnt& p, const TopoDS_Shape& shape) {
  const TopoDS_Vertex at = BRepBuilderAPI_MakeVertex(p);
  BRepExtrema_DistShapeShape distance(at, shape);
  if (!distance.IsDone()) throw SurfaceFilletRefusal{4};
  return distance.Value();
}

// The image of `face` in the General Fuse nearest `pick`.
TopoDS_Face fillet_kept(BRepAlgoAPI_BuilderAlgo& fuse, const TopoDS_Face& face,
                        const gp_Pnt& pick) {
  TopTools_ListOfShape images = fuse.Modified(face);
  if (images.IsEmpty()) images.Append(face);
  TopoDS_Face best;
  double nearest = 0.0;
  for (TopTools_ListIteratorOfListOfShape it(images); it.More(); it.Next()) {
    if (it.Value().ShapeType() != TopAbs_FACE) continue;
    const double d = fillet_distance(pick, it.Value());
    if (best.IsNull() || d < nearest) { best = TopoDS::Face(it.Value()); nearest = d; }
  }
  if (best.IsNull()) throw SurfaceFilletRefusal{5};
  return best;
}

TopoDS_Shape fillet_part(const std::vector<TopoDS_Face>& faces) {
  if (faces.empty()) throw SurfaceFilletRefusal{4};
  if (faces.size() == 1) return faces[0];
  BRep_Builder builder;
  TopoDS_Shell shell;
  builder.MakeShell(shell);
  for (const auto& face : faces) builder.Add(shell, face);
  return shell;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_surface_fillet(
    const std::uint8_t* a, std::size_t a_length, const std::uint8_t* b, std::size_t b_length,
    const double* picks, double radius, std::uint32_t flags, std::uint32_t format,
    std::uint8_t* output, std::size_t capacity, std::size_t* required,
    std::int32_t* reason) noexcept {
  if (a == nullptr || a_length == 0 || b == nullptr || b_length == 0 || picks == nullptr ||
      required == nullptr || reason == nullptr || !(radius > 0.0) ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  *reason = 0;
  const bool trim = (flags & 1u) != 0, join = (flags & 2u) != 0;
  try {
    const TopoDS_Shape sa = deserialize_shape(a, a_length), sb = deserialize_shape(b, b_length);
    exact_shape_budget(sa);
    exact_shape_budget(sb);
    const TopoDS_Face fa = fillet_only_face(sa, 1), fb = fillet_only_face(sb, 2);
    BRepAlgoAPI_BuilderAlgo fuse;
    TopTools_ListOfShape arguments;
    arguments.Append(fa);
    arguments.Append(fb);
    fuse.SetArguments(arguments);
    fuse.SetNonDestructive(true);
    fuse.Build();
    if (!fuse.IsDone() || fuse.HasErrors()) throw SurfaceFilletRefusal{3};
    const TopoDS_Face ka = fillet_kept(fuse, fa, gp_Pnt(picks[0], picks[1], picks[2]));
    const TopoDS_Face kb = fillet_kept(fuse, fb, gp_Pnt(picks[3], picks[4], picks[5]));
    TopTools_IndexedMapOfShape edges_a;
    TopExp::MapShapes(ka, TopAbs_EDGE, edges_a);
    std::vector<TopoDS_Edge> shared;
    for (TopExp_Explorer ex(kb, TopAbs_EDGE); ex.More(); ex.Next())
      if (edges_a.Contains(ex.Current())) shared.push_back(TopoDS::Edge(ex.Current()));
    if (shared.empty()) throw SurfaceFilletRefusal{3};
    BRep_Builder builder;
    TopoDS_Shell shell;
    builder.MakeShell(shell);
    builder.Add(shell, ka);
    builder.Add(shell, kb);
    BRepFilletAPI_MakeFillet fillet(shell);
    for (const auto& edge : shared) fillet.Add(radius, edge);
    fillet.Build();
    if (!fillet.IsDone()) throw SurfaceFilletRefusal{6};
    const TopoDS_Shape result = fillet.Shape();
    if (!BRepCheck_Analyzer(result, true).IsValid()) throw SurfaceFilletRefusal{7};
    TopTools_IndexedMapOfShape blend;
    for (int i = 1; i <= fillet.NbSurfaces(); ++i)
      for (TopTools_ListIteratorOfListOfShape it(fillet.NewFaces(i)); it.More(); it.Next())
        blend.Add(it.Value());
    std::vector<TopoDS_Face> made, first, second;
    // A kept piece trimmed by the fillet lies on (inside) its own kept piece and clear of
    // the other one, which the blend now separates it from.
    auto apart = [](const TopoDS_Shape& x, const TopoDS_Shape& y) {
      BRepExtrema_DistShapeShape distance(x, y);
      if (!distance.IsDone()) throw SurfaceFilletRefusal{8};
      return distance.Value();
    };
    for (TopExp_Explorer ex(result, TopAbs_FACE); ex.More(); ex.Next()) {
      const TopoDS_Face f = TopoDS::Face(ex.Current());
      if (blend.Contains(f)) { made.push_back(f); continue; }
      const double da = apart(f, ka), db = apart(f, kb);
      if (da < db) first.push_back(f);
      else if (db < da) second.push_back(f);
      else throw SurfaceFilletRefusal{8};
    }
    if (made.empty()) throw SurfaceFilletRefusal{4};
    TopoDS_Compound out;
    builder.MakeCompound(out);
    if (join) {
      builder.Add(out, result);
    } else {
      if (trim) {
        builder.Add(out, fillet_part(first));
        builder.Add(out, fillet_part(second));
      }
      builder.Add(out, fillet_part(made));
    }
    return write_shape(out, format, output, capacity, required);
  } catch (const SurfaceFilletRefusal& r) {
    *reason = r.reason;
    return kPolicyRefused;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { *reason = 4; return kPolicyRefused;
  } catch (...) { return kUnexpectedFailure; }
}
