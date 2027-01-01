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
// failed (radius too large for the corner, or tangent surfaces), 13 Extend on a surface
// kind that cannot be extended exactly, 14 the extended input could not be cut back.
//
// Extend (flags bit 4; help: "when one input surface is longer than the other, the fillet
// surface is extended on the longer edge"): both inputs are enlarged within their OWN
// exact surfaces (an elementary surface keeps its kind with wider parameter bounds -- a
// periodic direction becomes its full period; a BSpline is extended by GeomLib's
// curvature-continuous extrapolation), clipped to one common box so each splits the other
// completely, and filleted; the blend is then cut by the planes
// normal to the intersection where the LONGER input's edge ends (a rolling-ball fillet
// ends in its own cross-section arc), so it stays exact (CYLINDER/TORUS stay analytic).
// OURS: the inputs themselves are not extended -- their trimmed pieces are cut back to
// the original faces (General Fuse split, interior on the original kept); with Join the
// pieces are sewn into one polysurface; the enlargement uses each input's outer face
// bounds; an intersection whose longer edge covers several partial pieces is refused (13).
#include <BRepAlgoAPI_BuilderAlgo.hxx>
#include <BRepAlgoAPI_Common.hxx>
#include <BRepAlgoAPI_Splitter.hxx>
#include <BRepTopAdaptor_FClass2d.hxx>
#include <GeomLib.hxx>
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

struct FilletRun {
  TopoDS_Shape result;
  std::vector<TopoDS_Face> made, first, second;
  std::vector<TopoDS_Edge> spine;  // the shared (intersection) edges the ball rolled along
};

// `radii` (count >= 1): one value is a constant-radius fillet; two or more are the radii
// of an EVOLVING fillet (VariableFilletSrf, #1716) at evenly spaced points along the one
// shared edge, the first at the end nearer the first pick (ChFi3d's radius law; the blend
// stays exact to OCCT tolerance, never facets). A variable fillet over more than one
// shared edge is refused (15). `at` (nullable, count values, 0 first and 1 last, strictly
// increasing): each radius's fraction of the edge's parameter range from the end nearer the
// first pick (VariableFilletSrf handles moved or added along the edge, B38.36); null is
// evenly spaced.
FilletRun fillet_run(const TopoDS_Face& fa, const TopoDS_Face& fb, const double* picks,
                     const double* radii, const std::size_t count,
                     const double* at = nullptr) {
  const double radius = radii[0];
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
  if (count == 1) {
    for (const auto& edge : shared) fillet.Add(radius, edge);
  } else {
    if (shared.size() != 1) throw SurfaceFilletRefusal{15};
    const TopoDS_Edge& edge = shared[0];
    fillet.Add(edge);
    // The spine runs along the edge's own parameter; the first radius goes at the end
    // nearer the first pick.
    BRepAdaptor_Curve along(edge);
    const gp_Pnt pick(picks[0], picks[1], picks[2]);
    const bool reversed = along.Value(along.LastParameter()).Distance(pick) <
                          along.Value(along.FirstParameter()).Distance(pick);
    const bool flipped = reversed;
    TColgp_Array1OfPnt2d law(1, static_cast<int>(count));
    for (std::size_t i = 0; i < count; ++i) {
      const double u =
          at != nullptr ? at[i] : static_cast<double>(i) / static_cast<double>(count - 1);
      law(static_cast<int>(i) + 1) = gp_Pnt2d(flipped ? 1.0 - u : u, radii[i]);
    }
    if (flipped) {  // the law's parameters must increase
      for (int i = 1, j = static_cast<int>(count); i < j; ++i, --j) {
        const gp_Pnt2d t = law(i);
        law(i) = law(j);
        law(j) = t;
      }
    }
    fillet.SetRadius(law, 1, 1);
  }
  fillet.Build();
  if (!fillet.IsDone()) throw SurfaceFilletRefusal{6};
  FilletRun run;
  run.spine = shared;
  run.result = fillet.Shape();
  if (!BRepCheck_Analyzer(run.result, true).IsValid()) throw SurfaceFilletRefusal{7};
  TopTools_IndexedMapOfShape blend;
  for (int i = 1; i <= fillet.NbSurfaces(); ++i)
    for (TopTools_ListIteratorOfListOfShape it(fillet.NewFaces(i)); it.More(); it.Next())
      blend.Add(it.Value());
  // A kept piece trimmed by the fillet lies on (inside) its own kept piece and clear of
  // the other one, which the blend now separates it from.
  auto apart = [](const TopoDS_Shape& x, const TopoDS_Shape& y) {
    BRepExtrema_DistShapeShape distance(x, y);
    if (!distance.IsDone()) throw SurfaceFilletRefusal{8};
    return distance.Value();
  };
  for (TopExp_Explorer ex(run.result, TopAbs_FACE); ex.More(); ex.Next()) {
    const TopoDS_Face f = TopoDS::Face(ex.Current());
    if (blend.Contains(f)) {
      run.made.push_back(f);
      continue;
    }
    const double da = apart(f, ka), db = apart(f, kb);
    if (da < db) run.first.push_back(f);
    else if (db < da) run.second.push_back(f);
    else throw SurfaceFilletRefusal{8};
  }
  if (run.made.empty()) throw SurfaceFilletRefusal{4};
  return run;
}

// `face` enlarged within its own exact surface by `margin` (model units) on every side.
TopoDS_Face fillet_extended(const TopoDS_Face& face, const double margin) {
  TopLoc_Location location;
  Handle(Geom_Surface) surface = BRep_Tool::Surface(face, location);
  if (surface.IsNull()) throw SurfaceFilletRefusal{13};
  Standard_Real u0, u1, v0, v1;
  BRepTools::UVBounds(face, u0, u1, v0, v1);
  if (auto trimmed = Handle(Geom_RectangularTrimmedSurface)::DownCast(surface))
    surface = trimmed->BasisSurface();
  TopoDS_Face out;
  if (Handle(Geom_ElementarySurface)::DownCast(surface)) {
    // A periodic (angular) direction opens to its full period; a linear one grows by the
    // margin (planes, cylinder/cone lengths are arc-length parametrised).
    auto grow = [&](const bool periodic, const Standard_Real period, Standard_Real& lo,
                    Standard_Real& hi) {
      if (periodic) {
        const Standard_Real mid = 0.5 * (lo + hi);
        lo = mid - 0.5 * period;
        hi = mid + 0.5 * period;
      } else {
        lo -= margin;
        hi += margin;
      }
    };
    grow(surface->IsUPeriodic(), surface->IsUPeriodic() ? surface->UPeriod() : 0.0, u0, u1);
    grow(surface->IsVPeriodic(), surface->IsVPeriodic() ? surface->VPeriod() : 0.0, v0, v1);
    // A sphere's V (latitude) is bounded: clamp to the surface's own bounds.
    Standard_Real su0, su1, sv0, sv1;
    surface->Bounds(su0, su1, sv0, sv1);
    if (!surface->IsUPeriodic()) { u0 = std::max(u0, su0); u1 = std::min(u1, su1); }
    if (!surface->IsVPeriodic()) { v0 = std::max(v0, sv0); v1 = std::min(v1, sv1); }
    BRepBuilderAPI_MakeFace make(surface, u0, u1, v0, v1, 1e-7);
    if (!make.IsDone()) throw SurfaceFilletRefusal{13};
    out = make.Face();
  } else if (Handle(Geom_BSplineSurface)::DownCast(surface)) {
    Handle(Geom_BSplineSurface) copy =
        Handle(Geom_BSplineSurface)::DownCast(surface->Copy());
    copy->Segment(u0, u1, v0, v1);
    Handle(Geom_BoundedSurface) bounded = copy;
    for (const bool in_u : {true, false})
      for (const bool after : {true, false})
        GeomLib::ExtendSurfByLength(bounded, margin, 2, in_u, after);
    BRepBuilderAPI_MakeFace make(bounded, 1e-7);
    if (!make.IsDone()) throw SurfaceFilletRefusal{13};
    out = make.Face();
  } else {
    throw SurfaceFilletRefusal{13};
  }
  out.Location(location);
  out.Orientation(face.Orientation());
  return out;
}

double fillet_diag(const TopoDS_Shape& shape) {
  Bnd_Box box;
  BRepBndLib::Add(shape, box);
  if (box.IsVoid()) throw SurfaceFilletRefusal{4};
  return std::sqrt(box.SquareExtent());
}

// A point strictly inside `face` (a UV grid sample the face's own classifier calls IN).
bool fillet_inner_point(const TopoDS_Face& face, gp_Pnt& out) {
  Standard_Real u0, u1, v0, v1;
  BRepTools::UVBounds(face, u0, u1, v0, v1);
  BRepTopAdaptor_FClass2d classify(face, 1e-9);
  BRepAdaptor_Surface surface(face);
  constexpr int kSteps = 9;
  for (int i = 1; i < kSteps; ++i)
    for (int j = 1; j < kSteps; ++j) {
      const gp_Pnt2d uv(u0 + (u1 - u0) * i / kSteps, v0 + (v1 - v0) * j / kSteps);
      if (classify.Perform(uv) == TopAbs_IN) { out = surface.Value(uv.X(), uv.Y()); return true; }
    }
  return false;
}

// The faces of `pieces` cut back to `original` (the unextended input on the same
// surface): each piece is split by the original's boundary edges and the split faces
// whose interior lies on the original are kept.
std::vector<TopoDS_Face> fillet_cut_back(const std::vector<TopoDS_Face>& pieces,
                                         const TopoDS_Face& original) {
  std::vector<TopoDS_Face> out;
  for (const auto& piece : pieces) {
    BRepAlgoAPI_BuilderAlgo fuse;
    TopTools_ListOfShape arguments;
    arguments.Append(piece);
    arguments.Append(original);
    fuse.SetArguments(arguments);
    fuse.SetNonDestructive(true);
    fuse.SetFuzzyValue(1e-7);
    fuse.Build();
    if (!fuse.IsDone() || fuse.HasErrors()) throw SurfaceFilletRefusal{14};
    for (TopExp_Explorer ex(fuse.Shape(), TopAbs_FACE); ex.More(); ex.Next()) {
      const TopoDS_Face f = TopoDS::Face(ex.Current());
      gp_Pnt p;
      if (!fillet_inner_point(f, p)) continue;
      if (fillet_distance(p, original) <= 1e-6 && fillet_distance(p, piece) <= 1e-6)
        out.push_back(f);
    }
  }
  if (out.empty()) throw SurfaceFilletRefusal{14};
  return out;
}

// Where `original` covers the spine edge: [t0, t1] (bisected to 1e-12 of the range), its
// arc length, and whether it is the whole edge (several stretches: an approximate length
// for the comparison only, and never clipped).
struct Coverage {
  bool any = false, whole = false;
  int runs = 0;  // covered stretches; > 1 is clipped only if it is not the longer edge
  double t0 = 0.0, t1 = 0.0, length = 0.0;
};

Coverage fillet_coverage(const TopoDS_Edge& edge, const TopoDS_Face& original) {
  BRepAdaptor_Curve curve(edge);
  const double f = curve.FirstParameter(), l = curve.LastParameter();
  auto on = [&](const double t) { return fillet_distance(curve.Value(t), original) <= 1e-7; };
  constexpr int kSamples = 256;
  int first = -1, last = -1, runs = 0;
  bool previous = false;
  for (int i = 0; i <= kSamples; ++i) {
    const bool here = on(f + (l - f) * i / kSamples);
    if (here && !previous) ++runs;
    if (here) { if (first < 0) first = i; last = i; }
    previous = here;
  }
  Coverage c;
  c.runs = runs;
  if (first < 0) return c;
  if (runs > 1) {  // the covered fraction, for the longer-edge comparison only
    int covered = 0;
    for (int i = 0; i <= kSamples; ++i) covered += on(f + (l - f) * i / kSamples) ? 1 : 0;
    c.any = true;
    c.length = GCPnts_AbscissaPoint::Length(curve, f, l, 1e-12) * covered / (kSamples + 1);
    return c;
  }
  auto refine = [&](double in, double out) {
    for (int k = 0; k < 64; ++k) {
      const double mid = 0.5 * (in + out);
      (on(mid) ? in : out) = mid;
    }
    return in;
  };
  c.any = true;
  c.t0 = first == 0 ? f : refine(f + (l - f) * first / kSamples, f + (l - f) * (first - 1) / kSamples);
  c.t1 = last == kSamples ? l : refine(f + (l - f) * last / kSamples, f + (l - f) * (last + 1) / kSamples);
  c.whole = first == 0 && last == kSamples;
  c.length = GCPnts_AbscissaPoint::Length(curve, c.t0, c.t1, 1e-12);
  return c;
}

// The blend faces cut to the spine span [t0, t1] of `edge`: split by the planes normal to
// the spine there (a rolling-ball fillet ends in its own cross-section arc) and the pieces
// between them kept. A plane at an edge end is skipped.
std::vector<TopoDS_Face> fillet_clip(const std::vector<TopoDS_Face>& made,
                                     const TopoDS_Edge& edge, const Coverage& c,
                                     const double size) {
  BRepAdaptor_Curve curve(edge);
  struct Cut { gp_Pnt at; gp_Vec dir; };
  std::vector<Cut> cuts;  // keep the side (q - at) . dir >= 0
  auto add = [&](const double t, const double sign) {
    gp_Pnt p; gp_Vec d;
    curve.D1(t, p, d);
    if (d.Magnitude() <= 1e-12) throw SurfaceFilletRefusal{13};
    cuts.push_back({p, d.Normalized() * sign});
  };
  if (c.t0 > curve.FirstParameter() + 1e-12) add(c.t0, 1.0);
  if (c.t1 < curve.LastParameter() - 1e-12) add(c.t1, -1.0);
  if (cuts.empty()) return made;
  TopTools_ListOfShape args, tools;
  for (const auto& f : made) args.Append(f);
  for (const auto& k : cuts) {
    const gp_Pln plane(k.at, gp_Dir(k.dir));
    tools.Append(BRepBuilderAPI_MakeFace(plane, -size, size, -size, size).Face());
  }
  BRepAlgoAPI_Splitter splitter;
  splitter.SetArguments(args);
  splitter.SetTools(tools);
  splitter.Build();
  if (!splitter.IsDone() || splitter.HasErrors()) throw SurfaceFilletRefusal{14};
  std::vector<TopoDS_Face> out;
  for (TopExp_Explorer ex(splitter.Shape(), TopAbs_FACE); ex.More(); ex.Next()) {
    const TopoDS_Face f = TopoDS::Face(ex.Current());
    gp_Pnt q;
    if (!fillet_inner_point(f, q)) continue;
    bool keep = true;
    for (const auto& k : cuts) keep = keep && gp_Vec(k.at, q).Dot(k.dir) >= 0.0;
    if (keep) out.push_back(f);
  }
  if (out.empty()) throw SurfaceFilletRefusal{14};
  return out;
}
}  // namespace

namespace {
std::int32_t surface_fillet_run(
    const std::uint8_t* a, std::size_t a_length, const std::uint8_t* b, std::size_t b_length,
    const double* picks, const double* radii, std::size_t count, std::uint32_t flags,
    std::uint32_t format, std::uint8_t* output, std::size_t capacity, std::size_t* required,
    std::int32_t* reason, const double* at = nullptr) noexcept {
  if (a == nullptr || a_length == 0 || b == nullptr || b_length == 0 || picks == nullptr ||
      required == nullptr || reason == nullptr || radii == nullptr || count == 0 ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  for (std::size_t i = 0; i < count; ++i)
    if (!(radii[i] > 0.0)) return kInvalidArgument;
  // A variable fillet with Extend is not implemented yet (16).
  if (count > 1 && (flags & 4u) != 0) {
    *reason = 16;
    return kPolicyRefused;
  }
  const double radius = *std::max_element(radii, radii + count);
  *required = 0;
  *reason = 0;
  const bool trim = (flags & 1u) != 0, join = (flags & 2u) != 0, extend = (flags & 4u) != 0;
  try {
    const TopoDS_Shape sa = deserialize_shape(a, a_length), sb = deserialize_shape(b, b_length);
    exact_shape_budget(sa);
    exact_shape_budget(sb);
    const TopoDS_Face fa = fillet_only_face(sa, 1), fb = fillet_only_face(sb, 2);
    FilletRun run;
    bool sew = false;
    if (!extend) {
      run = fillet_run(fa, fb, picks, radii, count, at);
    } else {
      // Both inputs enlarged within their own surfaces, so each crosses the other fully
      // and the ball rolls past both ends; the blend is then cut to the span of the
      // LONGER input's edge along the intersection.
      // Both are then clipped to ONE box around the inputs, so their intersection ends on
      // the box walls for both and each splits the other completely.
      const double half = fillet_diag(fa) + fillet_diag(fb) + 4.0 * radius;
      const double margin = 4.0 * half;
      Bnd_Box around;
      BRepBndLib::Add(fa, around);
      BRepBndLib::Add(fb, around);
      Standard_Real x0, y0, z0, x1, y1, z1;
      around.Get(x0, y0, z0, x1, y1, z1);
      const gp_Pnt mid(0.5 * (x0 + x1), 0.5 * (y0 + y1), 0.5 * (z0 + z1));
      const TopoDS_Shape box =
          BRepPrimAPI_MakeBox(mid.Translated(gp_Vec(-half, -half, -half)),
                              mid.Translated(gp_Vec(half, half, half)))
              .Solid();
      auto clipped = [&](const TopoDS_Face& face) {
        BRepAlgoAPI_Common common(fillet_extended(face, margin), box);
        if (!common.IsDone() || common.HasErrors()) throw SurfaceFilletRefusal{13};
        TopTools_IndexedMapOfShape faces;
        TopExp::MapShapes(common.Shape(), TopAbs_FACE, faces);
        if (faces.Extent() != 1) throw SurfaceFilletRefusal{13};
        return TopoDS::Face(faces(1));
      };
      run = fillet_run(clipped(fa), clipped(fb), picks, radii, count, at);
      std::vector<Coverage> ca, cb;
      double la = 0.0, lb = 0.0;
      for (const auto& e : run.spine) {
        ca.push_back(fillet_coverage(e, fa));
        cb.push_back(fillet_coverage(e, fb));
        la += ca.back().length;
        lb += cb.back().length;
      }
      const std::vector<Coverage>& longer = la >= lb ? ca : cb;
      if (run.spine.size() == 1 && !longer[0].whole) {
        if (!longer[0].any) throw SurfaceFilletRefusal{3};
        if (longer[0].runs > 1) throw SurfaceFilletRefusal{13};
        run.made = fillet_clip(run.made, run.spine[0], longer[0], 4.0 * margin);
      } else {
        for (const auto& c : longer)
          if (!c.whole) throw SurfaceFilletRefusal{13};  // V1: one partial spine edge only
      }
      run.first = fillet_cut_back(run.first, fa);
      run.second = fillet_cut_back(run.second, fb);
      sew = true;
    }
    BRep_Builder builder;
    TopoDS_Compound out;
    builder.MakeCompound(out);
    if (join && !sew) {
      builder.Add(out, run.result);
    } else if (join) {
      BRepBuilderAPI_Sewing sewing(1e-6);
      for (const auto* part : {&run.first, &run.second, &run.made})
        for (const auto& face : *part) sewing.Add(face);
      sewing.Perform();
      const TopoDS_Shape sewed = sewing.SewedShape();
      if (sewed.IsNull() || !BRepCheck_Analyzer(sewed, true).IsValid())
        throw SurfaceFilletRefusal{7};
      builder.Add(out, sewed);
    } else {
      if (trim) {
        builder.Add(out, fillet_part(run.first));
        builder.Add(out, fillet_part(run.second));
      }
      builder.Add(out, fillet_part(run.made));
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
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_surface_fillet(
    const std::uint8_t* a, std::size_t a_length, const std::uint8_t* b, std::size_t b_length,
    const double* picks, double radius, std::uint32_t flags, std::uint32_t format,
    std::uint8_t* output, std::size_t capacity, std::size_t* required,
    std::int32_t* reason) noexcept {
  return surface_fillet_run(a, a_length, b, b_length, picks, &radius, 1, flags, format,
                            output, capacity, required, reason);
}

// VariableFilletSrf (#1716): `radii` (count >= 2) along the one shared edge, see fillet_run.
extern "C" std::int32_t narwhal_occt_adapter_surface_fillet_variable(
    const std::uint8_t* a, std::size_t a_length, const std::uint8_t* b, std::size_t b_length,
    const double* picks, const double* radii, std::size_t count, std::uint32_t flags,
    std::uint32_t format, std::uint8_t* output, std::size_t capacity, std::size_t* required,
    std::int32_t* reason) noexcept {
  if (count < 2 || radii == nullptr) return kInvalidArgument;
  // flags bit 8 (FILLET_AT): `radii` holds `count` positions along the edge, then the
  // `count` radii (see fillet_run's `at`).
  if ((flags & 8u) != 0) {
    if (radii[0] != 0.0 || radii[count - 1] != 1.0) return kInvalidArgument;
    for (std::size_t i = 1; i < count; ++i)
      if (!(radii[i] > radii[i - 1])) return kInvalidArgument;
    return surface_fillet_run(a, a_length, b, b_length, picks, radii + count, count,
                              flags & ~8u, format, output, capacity, required, reason, radii);
  }
  return surface_fillet_run(a, a_length, b, b_length, picks, radii, count, flags, format,
                            output, capacity, required, reason);
}
