// Native recipe replay: swept and surface kinds. Mirrors occt_backend.make_pipe /
// (retired Python originals) make_pipe_tapered / make_sweep1 / make_edge_surface (+ _bspline_any) / make_shell /
// make_thick_surface / make_polyhedron / split_piece (+ curve_tools_on_face, split_face,
// merge_seam_pieces, face_signature). Included after recipe_profiles.inc and
// exact_conversion.inc. Exact OCCT geometry only; every failure is reported.

#include <algorithm>
#include <BRepAdaptor_CompCurve.hxx>
#include <BRepAdaptor_Curve.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <BRepAlgoAPI_Splitter.hxx>
#include <BRepBuilderAPI_Sewing.hxx>
#include <BRepExtrema_DistShapeShape.hxx>
#include <BRepLib.hxx>
#include <BRepOffsetAPI_MakePipe.hxx>
#include <BRepOffsetAPI_MakePipeShell.hxx>
#include <BRepOffsetAPI_MakeThickSolid.hxx>
#include <BRepOffsetAPI_NormalProjection.hxx>
#include <BRepOffset_MakeOffset.hxx>
#include <BRepPrimAPI_MakeCone.hxx>
#include <BRepProj_Projection.hxx>
#include <GeomAdaptor_Curve.hxx>
#include <GeomConvert.hxx>
#include <GeomConvert_CompCurveToBSplineCurve.hxx>
#include <GeomFill_BSplineCurves.hxx>
#include <Geom_BezierCurve.hxx>
#include <Law_BSpFunc.hxx>
#include <Law_BSpline.hxx>
#include <Law_Linear.hxx>
#include <Law_S.hxx>
#include <TopLoc_Location.hxx>
#include <TopTools_ListOfShape.hxx>
#include <gp_Lin.hxx>

namespace {

// A recipe the Python kernel rejects with KernelError (not an OCCT exception).
struct SurfaceRefusal {};
struct SurfaceKernelFailure {};

template <typename Operation>
std::int32_t surface_guard(void* const context, Operation&& operation) noexcept {
  return replay_guard(context, [&](RecipeReplay& replay) -> std::int32_t {
    try {
      return operation(replay);
    } catch (const SurfaceRefusal&) {
      return kPolicyRefused;
    } catch (const CapRefusal&) {
      return kPolicyRefused;
    } catch (const JoinRefusal&) {
      return kPolicyRefused;
    } catch (const CapLimit&) {
      return kLimitExceeded;
    } catch (const ExactBudgetExceeded&) {
      return kLimitExceeded;
    } catch (const SurfaceKernelFailure&) {
      return kKernelFailure;
    }
  });
}

std::vector<TopoDS_Edge> surface_edges(const TopoDS_Shape& shape) {
  std::vector<TopoDS_Edge> out;
  for (TopExp_Explorer e(shape, TopAbs_EDGE); e.More(); e.Next()) {
    out.push_back(TopoDS::Edge(e.Current()));
  }
  return out;
}

std::vector<TopoDS_Face> surface_explored_faces(const TopoDS_Shape& shape) {
  std::vector<TopoDS_Face> out;
  for (TopExp_Explorer e(shape, TopAbs_FACE); e.More(); e.Next()) {
    out.push_back(TopoDS::Face(e.Current()));
  }
  return out;
}

// occt_backend.unique_faces
std::vector<TopoDS_Face> surface_unique_faces(const TopoDS_Shape& shape) {
  NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> map;
  TopExp::MapShapes(shape, TopAbs_FACE, map);
  std::vector<TopoDS_Face> out;
  for (int i = 1; i <= map.Extent(); ++i) {
    out.push_back(TopoDS::Face(map.FindKey(i)));
  }
  return out;
}

// occt_backend._outward (solid_count counts with an explorer).
TopoDS_Shape surface_outward(const TopoDS_Shape& shape) {
  std::size_t solids = 0;
  for (TopExp_Explorer e(shape, TopAbs_SOLID); e.More(); e.Next()) ++solids;
  if (solids == 1 && replay_volume(shape) < 0.0) {
    return shape.Reversed();
  }
  return shape;
}

// Port of the retired Python occt_backend._wire_is_straight with GeomAbs_Line.
bool surface_wire_is_straight(const TopoDS_Wire& wire, const gp_Pnt& start, const gp_Pnt& end) {
  const std::vector<TopoDS_Edge> edges = surface_edges(wire);
  const double length = start.Distance(end);
  if (edges.size() != 1 || length <= 1e-12) {
    return false;
  }
  const BRepAdaptor_Curve c(edges[0]);
  const GeomAbs_CurveType kind = c.GetType();
  if (kind == GeomAbs_Line) {
    return true;
  }
  std::vector<gp_Pnt> poles;
  if (kind == GeomAbs_BSplineCurve) {
    const Handle(Geom_BSplineCurve) geom = c.BSpline();
    for (int i = 1; i <= geom->NbPoles(); ++i) poles.push_back(geom->Pole(i));
  } else if (kind == GeomAbs_BezierCurve) {
    const Handle(Geom_BezierCurve) geom = c.Bezier();
    for (int i = 1; i <= geom->NbPoles(); ++i) poles.push_back(geom->Pole(i));
  } else {
    return false;
  }
  const gp_Lin chord(start, gp_Dir(gp_Vec(start, end)));
  const double tol = 1e-12 * std::max(1.0, length);
  for (const gp_Pnt& pole : poles) {
    if (!(chord.Distance(pole) <= tol)) return false;
  }
  return true;
}

// Port of the retired Python _bspline_any: one edge -> its trimmed B-spline; a joined curve's segments
// concatenated exactly in stored order.
Handle(Geom_BSplineCurve) surface_bspline_any(const TopoDS_Wire& whole,
                                              const std::vector<TopoDS_Wire>& segments,
                                              const bool polycurve) {
  const std::vector<TopoDS_Edge> edges = surface_edges(whole);
  if (edges.size() == 1) {
    const BRepAdaptor_Curve a(edges[0]);
    double first = 0.0, last = 0.0;
    const Handle(Geom_Curve) c = BRep_Tool::Curve(edges[0], first, last);
    return GeomConvert::CurveToBSplineCurve(
        new Geom_TrimmedCurve(c, a.FirstParameter(), a.LastParameter()));
  }
  if (!polycurve || edges.empty()) {
    throw SurfaceRefusal{};  // an edge-surface boundary must be ONE curve
  }
  std::optional<GeomConvert_CompCurveToBSplineCurve> joiner;
  for (const TopoDS_Wire& segment : segments) {
    const Handle(Geom_BSplineCurve) bs = surface_bspline_any(segment, {}, false);
    if (!joiner) {
      joiner.emplace(bs);
    } else if (!joiner->Add(bs, 1e-7, true)) {
      throw SurfaceRefusal{};  // segments do not meet end to end
    }
  }
  if (!joiner) throw SurfaceRefusal{};
  return joiner->BSplineCurve();
}

double surface_distance(const TopoDS_Shape& shape, const gp_Pnt& p) {
  const TopoDS_Vertex v = BRepBuilderAPI_MakeVertex(gp_Pnt(p.X(), p.Y(), p.Z())).Vertex();
  BRepExtrema_DistShapeShape ext(v, shape);
  return ext.IsDone() ? ext.Value() : std::numeric_limits<double>::infinity();
}

// The cutting tools of a split (retired occt_backend.curve_tools_on_face; tol 1e-7, pull
// tolerance 1e-7: OCCT's default left a pulled edge 4.6e-7 off the surface, 1e-9 failed).
// `how` (optional) receives one code per curve: 0 on the surface (used as is), 1 projected
// along its plane normal, 2 pulled by closest points, 3 misses the surface.
std::vector<TopoDS_Shape> surface_curve_tools(const TopoDS_Face& face,
                                              const std::vector<TopoDS_Wire>& wires,
                                              const double* const normals,
                                              const std::uint32_t* const has_normal,
                                              std::vector<std::uint8_t>* const how = nullptr) {
  const double tol = 1e-7;
  std::vector<TopoDS_Shape> tools;
  for (std::size_t i = 0; i < wires.size(); ++i) {
    const TopoDS_Wire& w = wires[i];
    const BRepAdaptor_CompCurve a(w);
    const double t0 = a.FirstParameter(), t1 = a.LastParameter();
    bool on_surface = true;
    std::vector<gp_Pnt> pts;
    for (int k = 0; k < 33; ++k) {
      pts.push_back(a.Value(t0 + (t1 - t0) * k / 32));
    }
    for (const gp_Pnt& p : pts) {
      if (!(surface_distance(face, p) <= tol)) {
        on_surface = false;
        break;
      }
    }
    if (on_surface) {
      tools.push_back(w);
      if (how != nullptr) how->push_back(0);
      continue;
    }
    TopoDS_Compound comp;
    BRep_Builder b;
    b.MakeCompound(comp);
    std::size_t hits = 0;
    if (has_normal[i] == 1) {
      const double* n = normals + 3 * i;
      BRepProj_Projection proj(w, face, gp_Dir(n[0], n[1], n[2]));
      while (proj.More()) {
        b.Add(comp, proj.Current());
        ++hits;
        proj.Next();
      }
    } else {
      BRepOffsetAPI_NormalProjection np(face);
      np.Add(w);
      np.SetParams(1e-7, 1e-7, GeomAbs_C2, 14, 64);
      np.Compute3d(true);
      np.Build();
      TopTools_ListOfShape built;
      if (np.IsDone() && np.BuildWire(built)) {
        for (const TopoDS_Shape& wire : built) {
          b.Add(comp, wire);
          ++hits;
        }
      }
    }
    if (hits == 0) {
      if (how != nullptr) how->push_back(3);  // misses the surface
      continue;
    }
    if (how != nullptr) how->push_back(has_normal[i] == 1 ? 1 : 2);
    tools.push_back(comp);
  }
  return tools;
}

// occt_backend.split_face
std::vector<TopoDS_Face> surface_split_face(const TopoDS_Face& face,
                                            const std::vector<TopoDS_Shape>& tools) {
  TopTools_ListOfShape args, tool_list;
  args.Append(face);
  for (const TopoDS_Shape& t : tools) tool_list.Append(t);
  BRepAlgoAPI_Splitter sp;
  sp.SetArguments(args);
  sp.SetTools(tool_list);
  sp.Build();
  if (!sp.IsDone()) throw SurfaceRefusal{};
  return surface_explored_faces(sp.Shape());
}

// Seam merge (the retired Python occt_backend.merge_seam_pieces), tol 1e-7
std::vector<TopoDS_Face> surface_merge_seam_pieces(const TopoDS_Face& face,
                                                   const std::vector<TopoDS_Face>& pieces) {
  const double tol = 1e-7;
  std::vector<TopoDS_Edge> seams;
  for (const TopoDS_Edge& e : surface_edges(face)) {
    if (BRep_Tool::IsClosed(e, face)) seams.push_back(e);
  }
  if (seams.empty() || pieces.size() < 2) return pieces;
  TopoDS_Compound seam_comp;
  BRep_Builder builder;
  builder.MakeCompound(seam_comp);
  for (const TopoDS_Edge& e : seams) builder.Add(seam_comp, e);
  auto on_seam = [&](const TopoDS_Edge& e) {
    const BRepAdaptor_Curve a(e);
    const double t0 = a.FirstParameter(), t1 = a.LastParameter();
    for (int k = 0; k < 9; ++k) {
      if (surface_distance(seam_comp, a.Value(t0 + (t1 - t0) * (k + 0.5) / 9)) > tol) {
        return false;
      }
    }
    return true;
  };
  std::vector<std::size_t> parent(pieces.size());
  for (std::size_t i = 0; i < parent.size(); ++i) parent[i] = i;
  auto find = [&](std::size_t i) {
    while (parent[i] != i) {
      parent[i] = parent[parent[i]];
      i = parent[i];
    }
    return i;
  };
  std::vector<std::vector<TopoDS_Edge>> pe;
  for (const TopoDS_Face& p : pieces) pe.push_back(surface_edges(p));
  for (std::size_t i = 0; i < pieces.size(); ++i) {
    for (std::size_t j = i + 1; j < pieces.size(); ++j) {
      bool shared = false;
      for (const TopoDS_Edge& ei : pe[i]) {
        for (const TopoDS_Edge& ej : pe[j]) {
          if (ei.IsSame(ej) && on_seam(ei)) {
            shared = true;
            break;
          }
        }
        if (shared) break;
      }
      if (shared) parent[find(i)] = find(j);
    }
  }
  // Python dict order: groups keyed by root, in order of their first member.
  std::vector<std::size_t> roots;
  std::vector<std::vector<TopoDS_Face>> groups;
  for (std::size_t i = 0; i < pieces.size(); ++i) {
    const std::size_t r = find(i);
    std::size_t g = 0;
    while (g < roots.size() && roots[g] != r) ++g;
    if (g == roots.size()) {
      roots.push_back(r);
      groups.emplace_back();
    }
    groups[g].push_back(pieces[i]);
  }
  std::vector<TopoDS_Face> out;
  for (const std::vector<TopoDS_Face>& grp : groups) {
    if (grp.size() == 1) {
      out.push_back(grp[0]);
      continue;
    }
    BRepBuilderAPI_Sewing sew(tol);
    for (const TopoDS_Face& f : grp) sew.Add(f);
    sew.Perform();
    ShapeUpgrade_UnifySameDomain uni(sew.SewedShape(), true, true, false);
    uni.Build();
    const std::vector<TopoDS_Face> merged = surface_explored_faces(uni.Shape());
    if (merged.size() == 1) {
      out.push_back(merged[0]);
    } else {
      out.insert(out.end(), grp.begin(), grp.end());
    }
  }
  return out;
}

// mass_properties(face, solid=False)["area"]: non-elementary faces integrate on their
// seam-safe NURBS conversion (via BinTools, as occt_backend._nurbs_convert), eps 1e-11.
double surface_signature_area(const TopoDS_Face& face) {
  TopoDS_Shape s = face;
  const GeomAbs_SurfaceType type = BRepAdaptor_Surface(face).GetType();
  if (type != GeomAbs_Plane && type != GeomAbs_Cylinder && type != GeomAbs_Sphere &&
      type != GeomAbs_Cone && type != GeomAbs_Torus) {
    const std::string data = serialize_shape(face);
    const TopoDS_Shape source =
        deserialize_shape(reinterpret_cast<const std::uint8_t*>(data.data()), data.size());
    const TopoDS_Shape clean = BRepBuilderAPI_Copy(source, true, false).Shape();
    BRepTools::Clean(clean);
    const std::string converted = serialize_shape(SeamSafeNurbsConvert(clean).Shape());
    const TopoDS_Shape replacement = deserialize_shape(
        reinterpret_cast<const std::uint8_t*>(converted.data()), converted.size());
    BRepTools_ReShape reshape;
    for (TopExp_Explorer e(face, TopAbs_FACE); e.More(); e.Next()) {
      reshape.Replace(e.Current(), replacement);
    }
    s = reshape.Apply(face);
  }
  GProp_GProps props;
  span_safe_surface(s, props, 1e-11);
  return props.Mass();
}

// occt_backend.surface_centroid: raw face, eps 1e-9.
gp_Pnt surface_signature_centroid(const TopoDS_Face& face) {
  GProp_GProps props;
  span_safe_surface(face, props, 1e-9);
  return props.CentreOfMass();
}

void pipe_rail_end_frames(const TopoDS_Wire& rail, gp_Pnt& p0, gp_Vec& v0, gp_Pnt& p1,
                          gp_Vec& v1, bool& closed) {
  const BRepAdaptor_CompCurve adaptor(rail);
  const double t0 = adaptor.FirstParameter();
  const double t1 = adaptor.LastParameter();
  adaptor.D1(t0, p0, v0);
  adaptor.D1(t1, p1, v1);
  if (v0.Magnitude() <= 0.0 || v1.Magnitude() <= 0.0) {
    throw SurfaceRefusal{};
  }
  closed = adaptor.IsClosed() || p0.Distance(p1) <= 1e-9;
}

// Whether two edges of the rail, or its end and start when closed, meet at a corner.
bool pipe_rail_has_corner(const TopoDS_Wire& rail) {
  std::vector<std::pair<gp_Vec, gp_Vec>> ends;
  gp_Pnt first, last;
  for (BRepTools_WireExplorer ex(rail); ex.More(); ex.Next()) {
    const BRepAdaptor_Curve c(ex.Current());
    gp_Pnt p0, p1;
    gp_Vec v0, v1;
    c.D1(c.FirstParameter(), p0, v0);
    c.D1(c.LastParameter(), p1, v1);
    if (ex.Current().Orientation() == TopAbs_REVERSED) {
      std::swap(p0, p1);
      std::swap(v0, v1);
      v0.Reverse();
      v1.Reverse();
    }
    if (ends.empty()) first = p0;
    last = p1;
    ends.emplace_back(v0, v1);
  }
  const auto corner = [](const gp_Vec& in, const gp_Vec& out) {
    return in.Magnitude() > 0.0 && out.Magnitude() > 0.0 && in.Angle(out) > 1e-3;
  };
  for (std::size_t k = 1; k < ends.size(); ++k) {
    if (corner(ends[k - 1].second, ends[k].first)) return true;
  }
  return !ends.empty() && first.Distance(last) <= 1e-9 &&
         corner(ends.back().second, ends.front().first);
}

// A circle of one radius swept along the rail. OURS: round a corner MakePipe carries the section
// over unturned, which flattens the next leg, so such a rail gets mitred joints instead.
TopoDS_Shape pipe_constant_tube(const TopoDS_Wire& rail, const TopoDS_Wire& profile) {
  if (pipe_rail_has_corner(rail)) {
    BRepOffsetAPI_MakePipeShell ps(rail);
    ps.SetMode(false);
    ps.SetTolerance(1e-7, 1e-7, 1e-4);
    ps.SetTransitionMode(BRepBuilderAPI_RightCorner);
    ps.Add(profile, false, false);
    ps.Build();
    if (!ps.IsDone()) {
      throw SurfaceKernelFailure{};
    }
    return ps.Shape();
  }
  BRepOffsetAPI_MakePipe mk(rail, profile);
  mk.Build();
  if (!mk.IsDone()) {
    throw SurfaceKernelFailure{};
  }
  return mk.Shape();
}

TopoDS_Shape pipe_build_tube(const TopoDS_Wire& rail, const double r0, const double r1,
                             const std::uint32_t blend) {
  const BRepAdaptor_CompCurve adaptor(rail);
  const double t0 = adaptor.FirstParameter();
  const double t1 = adaptor.LastParameter();
  gp_Pnt origin;
  gp_Vec tangent;
  adaptor.D1(t0, origin, tangent);
  if (tangent.Magnitude() <= 0.0) {
    throw SurfaceRefusal{};
  }
  if (std::abs(r1 - r0) > 1e-12) {
    const gp_Pnt end = adaptor.Value(t1);
    if (blend == 0 && surface_wire_is_straight(rail, origin, end)) {
      const double length = origin.Distance(end);
      const gp_Ax2 axis(origin, gp_Dir(gp_Vec(origin, end)));
      BRepPrimAPI_MakeCone cone(axis, r0, r1, length);
      return cone.Cone().LateralFace();
    }
    const TopoDS_Wire profile =
        BRepBuilderAPI_MakeWire(
            BRepBuilderAPI_MakeEdge(new Geom_Circle(gp_Ax2(origin, gp_Dir(tangent)), 1.0)).Edge())
            .Wire();
    Handle(Law_Function) law;
    if (blend == 1) {
      Handle(Law_S) s = new Law_S();
      s->Set(0.0, r0, 1.0, r1);
      law = s;
    } else {
      Handle(Law_Linear) l = new Law_Linear();
      l->Set(0.0, r0, 1.0, r1);
      law = l;
    }
    BRepOffsetAPI_MakePipeShell ps(rail);
    ps.SetMode(false);
    ps.SetTolerance(1e-7, 1e-7, 1e-4);
    ps.SetLaw(profile, law, false, false);
    ps.Build();
    if (!ps.IsDone()) {
      throw SurfaceKernelFailure{};
    }
    return ps.Shape();
  }
  const gp_Ax2 axis(origin, gp_Dir(tangent));
  const TopoDS_Wire profile =
      BRepBuilderAPI_MakeWire(BRepBuilderAPI_MakeEdge(new Geom_Circle(axis, r0)).Edge()).Wire();
  return pipe_constant_tube(rail, profile);
}

bool pipe_solid_from_closed_shell(const TopoDS_Shape& shape, TopoDS_Solid& out) {
  if (shape.ShapeType() == TopAbs_SOLID && replay_airtight(shape)) {
    TopoDS_Solid solid = TopoDS::Solid(shape);
    if (replay_volume(solid) < 0.0) {
      solid = TopoDS::Solid(solid.Reversed());
    }
    out = solid;
    return true;
  }
  std::vector<TopoDS_Shell> shells;
  for (TopExp_Explorer ex(shape, TopAbs_SHELL); ex.More(); ex.Next()) {
    shells.push_back(TopoDS::Shell(ex.Current()));
  }
  if (shells.size() != 1) {
    return false;
  }
  BRepBuilderAPI_MakeSolid mk(shells[0]);
  if (!mk.IsDone()) {
    return false;
  }
  TopoDS_Solid solid = mk.Solid();
  if (!replay_airtight(solid)) {
    return false;
  }
  if (replay_volume(solid) < 0.0) {
    solid = TopoDS::Solid(solid.Reversed());
  }
  out = solid;
  return true;
}

TopoDS_Face pipe_hemisphere_dome_face(const gp_Pnt& center, const gp_Vec& outward_dir,
                                      const double radius) {
  const gp_Ax2 axis(center, gp_Dir(outward_dir));
  const TopoDS_Shape hemi = BRepPrimAPI_MakeSphere(axis, radius, 0.0, 0.5 * kPi).Shape();
  for (TopExp_Explorer ex(hemi, TopAbs_FACE); ex.More(); ex.Next()) {
    const TopoDS_Face face = TopoDS::Face(ex.Current());
    if (BRepAdaptor_Surface(face).GetType() == GeomAbs_Sphere) {
      return face;
    }
  }
  throw SurfaceRefusal{};
}

TopoDS_Shape pipe_boolean(const TopoDS_Shape& a, const TopoDS_Shape& b, const bool is_union) {
  TopoDS_Shape result;
  bool done = false;
  if (is_union) {
    BRepAlgoAPI_Fuse builder(a, b);
    builder.Build();
    done = builder.IsDone();
    if (done) result = builder.Shape();
  } else {
    BRepAlgoAPI_Cut builder(a, b);
    builder.Build();
    done = builder.IsDone();
    if (done) result = builder.Shape();
  }
  if (!done || result.IsNull() || replay_count(result, TopAbs_SOLID) < 1) {
    throw SurfaceKernelFailure{};
  }
  try {
    const TopoDS_Shape unified = replay_unify(result);
    if (!unified.IsNull() && replay_valid(unified) &&
        replay_count(unified, TopAbs_SOLID) >= 1) {
      result = unified;
    }
  } catch (...) {
  }
  return result;
}

// Variable-radius pipe tube through sorted (normalized_arc_length, radius) knots.
// OURS: maps normalized arc-length fractions to BRepFill_Sweep's per-edge law parameter
// via GCPnts_AbscissaPoint and builds a single Law_BSpFunc over [0, 1] (degree-1 piecewise
// linear for Global, degree-3 piecewise zero-slope S-curve for Local), avoiding Law_Composite's
// uninitialized Bounds/Trim and unimplemented Continuity() in OCCT 8.0.1.
TopoDS_Shape pipe_build_tube_stations(const TopoDS_Wire& rail, const double* const params,
                                      const double* const radii, const std::size_t count,
                                      const std::uint32_t blend) {
  if (count < 2 || params == nullptr || radii == nullptr) {
    throw SurfaceRefusal{};
  }
  const BRepAdaptor_CompCurve adaptor(rail);
  const double t0 = adaptor.FirstParameter();
  gp_Pnt origin;
  gp_Vec tangent;
  adaptor.D1(t0, origin, tangent);
  if (tangent.Magnitude() <= 0.0) {
    throw SurfaceRefusal{};
  }

  // Walk spine edges in wire order, reversing TopAbs_REVERSED edges exactly as
  // BRepFill_Edge3DLaw does, so arc-length stations land at exact arc-length positions
  // even on non-uniform NURBS rails and unequal-segment polylines.
  struct RailEdge {
    Handle(Geom_Curve) curve;
    double first;
    double last;
    double cum_start;
    double cum_end;
    double edge_len;
  };
  std::vector<RailEdge> edges;
  double total_len = 0.0;
  for (BRepTools_WireExplorer wexp(rail); wexp.More(); wexp.Next()) {
    const TopoDS_Edge edge = wexp.Current();
    if (BRep_Tool::Degenerated(edge)) {
      continue;
    }
    double first = 0.0;
    double last = 0.0;
    Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, first, last);
    if (curve.IsNull() || !(last > first)) {
      throw SurfaceRefusal{};
    }
    if (edge.Orientation() == TopAbs_REVERSED) {
      Handle(Geom_TrimmedCurve) rev = new Geom_TrimmedCurve(curve, first, last);
      rev->Reverse();
      curve = rev;
      first = curve->FirstParameter();
      last = curve->LastParameter();
    }
    const GeomAdaptor_Curve ac(curve, first, last);
    const double edge_len = GCPnts_AbscissaPoint::Length(ac, 1e-7);
    if (!(edge_len > 0.0)) {
      throw SurfaceRefusal{};
    }
    edges.push_back(RailEdge{curve, first, last, total_len, total_len + edge_len, edge_len});
    total_len += edge_len;
  }
  if (edges.empty() || !(total_len > 0.0)) {
    throw SurfaceRefusal{};
  }

  std::vector<double> law_params(count, 0.0);
  for (std::size_t k = 0; k < count; ++k) {
    const double s = params[k];
    const double r = radii[k];
    if (!(r > 0.0) || !std::isfinite(r) || !std::isfinite(s)) {
      throw SurfaceRefusal{};
    }
    if (k == 0) {
      law_params[k] = 0.0;
      continue;
    }
    if (k + 1 == count) {
      law_params[k] = 1.0;
      continue;
    }
    if (!(s > params[k - 1] && s < 1.0)) {
      throw SurfaceRefusal{};
    }
    const double target_len = s * total_len;
    const RailEdge* chosen = &edges.back();
    for (const RailEdge& e : edges) {
      if (target_len <= e.cum_end) {
        chosen = &e;
        break;
      }
    }
    const double d = std::clamp(target_len - chosen->cum_start, 0.0, chosen->edge_len);
    double alpha = 0.0;
    if (d <= 0.0) {
      alpha = 0.0;
    } else if (d >= chosen->edge_len) {
      alpha = 1.0;
    } else {
      const GeomAdaptor_Curve ac(chosen->curve, chosen->first, chosen->last);
      const GCPnts_AbscissaPoint ap(1e-7, ac, d, chosen->first);
      if (!ap.IsDone()) {
        throw SurfaceKernelFailure{};
      }
      const double u = std::clamp(ap.Parameter(), chosen->first, chosen->last);
      alpha = (u - chosen->first) / (chosen->last - chosen->first);
    }
    law_params[k] = std::clamp((chosen->cum_start + alpha * chosen->edge_len) / total_len, 0.0, 1.0);
  }
  for (std::size_t k = 0; k + 1 < count; ++k) {
    if (!(law_params[k + 1] - law_params[k] > 1e-9)) {
      throw SurfaceRefusal{};
    }
  }

  const TopoDS_Wire profile =
      BRepBuilderAPI_MakeWire(
          BRepBuilderAPI_MakeEdge(new Geom_Circle(gp_Ax2(origin, gp_Dir(tangent)), 1.0)).Edge())
          .Wire();

  const int n = static_cast<int>(count);
  TColStd_Array1OfReal knots(1, n);
  TColStd_Array1OfInteger mults(1, n);
  for (int k = 1; k <= n; ++k) {
    knots.SetValue(k, law_params[static_cast<std::size_t>(k - 1)]);
  }
  Handle(Law_BSpline) bsp;
  if (blend == 1) {
    const int nb_poles = 3 * n - 2;
    TColStd_Array1OfReal poles(1, nb_poles);
    mults.SetValue(1, 4);
    for (int k = 2; k < n; ++k) {
      mults.SetValue(k, 3);
    }
    mults.SetValue(n, 4);
    poles.SetValue(1, radii[0]);
    for (int i = 0; i + 1 < n; ++i) {
      const double v0 = radii[static_cast<std::size_t>(i)];
      const double v1 = radii[static_cast<std::size_t>(i + 1)];
      poles.SetValue(3 * i + 2, v0);
      poles.SetValue(3 * i + 3, v1);
      poles.SetValue(3 * i + 4, v1);
    }
    bsp = new Law_BSpline(poles, knots, mults, 3, false);
  } else {
    TColStd_Array1OfReal poles(1, n);
    mults.SetValue(1, 2);
    for (int k = 2; k < n; ++k) {
      mults.SetValue(k, 1);
    }
    mults.SetValue(n, 2);
    for (int k = 1; k <= n; ++k) {
      poles.SetValue(k, radii[static_cast<std::size_t>(k - 1)]);
    }
    bsp = new Law_BSpline(poles, knots, mults, 1, false);
  }
  Handle(Law_Function) law = new Law_BSpFunc(bsp, law_params.front(), law_params.back());
  BRepOffsetAPI_MakePipeShell ps(rail);
  ps.SetMode(false);
  ps.SetTolerance(1e-7, 1e-7, 1e-4);
  ps.SetLaw(profile, law, false, false);
  ps.Build();
  if (!ps.IsDone()) {
    throw SurfaceKernelFailure{};
  }
  return ps.Shape();
}

// The flat face that closes a pipe's end, normal along outward_dir: the disc of radius outer,
// or with inner > 0 the ring between a hollow pipe's two walls.
TopoDS_Face pipe_flat_end_face(const gp_Pnt& center, const gp_Vec& outward_dir,
                               const double outer, const double inner = 0.0) {
  const gp_Ax2 axis(center, gp_Dir(outward_dir));
  const auto rim = [&](const double radius) {
    return BRepBuilderAPI_MakeWire(
               BRepBuilderAPI_MakeEdge(new Geom_Circle(axis, radius)).Edge())
        .Wire();
  };
  BRepBuilderAPI_MakeFace face(gp_Pln(gp_Ax3(axis)), rim(outer), true);
  if (inner > 0.0) {
    face.Add(TopoDS::Wire(rim(inner).Reversed()));
  }
  if (!face.IsDone()) {
    throw SurfaceKernelFailure{};
  }
  return face.Face();
}

// An open tube (or a hollow pipe's two) and the two faces that close its ends, sewn to one checked solid.
TopoDS_Shape pipe_sew_ends(const TopoDS_Shape& tube, const TopoDS_Face& start,
                           const TopoDS_Face& end) {
  BRepBuilderAPI_Sewing sew(1e-6);
  for (const TopoDS_Face& face : surface_explored_faces(tube)) {
    sew.Add(face);
  }
  sew.Add(start);
  sew.Add(end);
  sew.Perform();
  const TopoDS_Shape sewed = sew.SewedShape();
  std::vector<TopoDS_Shell> shells;
  for (TopExp_Explorer ex(sewed, TopAbs_SHELL); ex.More(); ex.Next()) {
    shells.push_back(TopoDS::Shell(ex.Current()));
  }
  if (shells.size() != 1) {
    throw SurfaceRefusal{};
  }
  BRepBuilderAPI_MakeSolid mk(shells[0]);
  if (!mk.IsDone()) {
    throw SurfaceRefusal{};
  }
  TopoDS_Solid solid = mk.Solid();
  if (!replay_airtight(solid)) {
    throw SurfaceRefusal{};
  }
  if (replay_volume(solid) < 0.0) {
    solid = TopoDS::Solid(solid.Reversed());
  }
  if (!BRepAlgoAPI_Check(solid, true, true).IsValid()) {
    throw SurfaceRefusal{};
  }
  return solid;
}

// cap_mode: 0 None, 1 Flat, 2 Round (analytic half spheres).
TopoDS_Shape pipe_cap_tube(const TopoDS_Wire& rail, const TopoDS_Shape& tube, const double r0,
                           const double r1, const std::uint32_t cap_mode) {
  if (cap_mode == 0) {
    return tube;
  }
  gp_Pnt p0, p1;
  gp_Vec v0, v1;
  bool closed = false;
  pipe_rail_end_frames(rail, p0, v0, p1, v1, closed);
  if (closed) {
    TopoDS_Solid solid;
    if (!pipe_solid_from_closed_shell(tube, solid)) {
      throw SurfaceRefusal{};
    }
    return solid;
  }
  if (cap_mode == 1) {
    if (replay_airtight(tube)) {
      return tube;
    }
    try {
      return cap_exact_candidate(tube, 1e-6);
    } catch (const CapRefusal&) {
      // OURS: along a freeform rail OCCT's tube is an approximation whose edges are looser than
      // Cap admits. The ends are still circles of known centre, normal and radius.
      return pipe_sew_ends(tube, pipe_flat_end_face(p0, v0.Reversed(), r0),
                           pipe_flat_end_face(p1, v1, r1));
    }
  }
  return pipe_sew_ends(tube, pipe_hemisphere_dome_face(p0, v0.Reversed(), r0),
                       pipe_hemisphere_dome_face(p1, v1, r1));
}

// Shrink a face's underlying surface to its active trim UV bounds (exact, no faceting).
TopoDS_Face surface_shrink_face(const TopoDS_Face& face) {
  double u0 = 0.0, u1 = 0.0, v0 = 0.0, v1 = 0.0;
  BRepTools::UVBounds(face, u0, u1, v0, v1);
  if (!(u1 > u0 && v1 > v0)) {
    return face;
  }
  const TopoDS_Face copied = TopoDS::Face(BRepBuilderAPI_Copy(face, true, false).Shape());
  const TopoDS_Face ff = TopoDS::Face(copied.Oriented(TopAbs_FORWARD));
  TopLoc_Location loc;
  const Handle(Geom_Surface) surf = BRep_Tool::Surface(ff, loc);
  if (surf.IsNull()) {
    return copied;
  }
  double su0 = 0.0, su1 = 0.0, sv0 = 0.0, sv1 = 0.0;
  surf->Bounds(su0, su1, sv0, sv1);
  if (!surf->IsUPeriodic()) {
    u0 = std::max(u0, su0);
    u1 = std::min(u1, su1);
  }
  if (!surf->IsVPeriodic()) {
    v0 = std::max(v0, sv0);
    v1 = std::min(v1, sv1);
  }
  if (!(u1 > u0 + 1e-12 && v1 > v0 + 1e-12)) {
    return face;
  }
  if (std::abs(u0 - su0) <= 1e-12 && std::abs(u1 - su1) <= 1e-12 &&
      std::abs(v0 - sv0) <= 1e-12 && std::abs(v1 - sv1) <= 1e-12) {
    return copied;
  }
  const double tol = std::max(BRep_Tool::Tolerance(ff), 1e-7);
  const Handle(Geom_BSplineSurface) bspline = Handle(Geom_BSplineSurface)::DownCast(surf);
  if (!bspline.IsNull() && !bspline->IsUPeriodic() && !bspline->IsVPeriodic()) {
    bspline->Segment(u0, u1, v0, v1);
    BRepTools::Update(copied);
    return copied;
  }

  struct EdgePCurve {
    TopoDS_Edge edge;
    bool is_closed;
    Handle(Geom2d_Curve) c2_fwd;
    Handle(Geom2d_Curve) c2_rev;
    double etol;
  };
  std::vector<EdgePCurve> pcurves;
  std::vector<TopoDS_Edge> seen;
  for (TopExp_Explorer exp(ff, TopAbs_EDGE); exp.More(); exp.Next()) {
    const TopoDS_Edge edge = TopoDS::Edge(exp.Current());
    bool already = false;
    for (const TopoDS_Edge& old : seen) {
      if (edge.IsSame(old)) {
        already = true;
        break;
      }
    }
    if (already) continue;
    seen.push_back(edge);
    const double etol = BRep_Tool::Tolerance(edge);
    double first = 0.0, last = 0.0;
    if (BRep_Tool::IsClosed(edge, ff)) {
      const Handle(Geom2d_Curve) c2_fwd = BRep_Tool::CurveOnSurface(
          TopoDS::Edge(edge.Oriented(TopAbs_FORWARD)), ff, first, last);
      const Handle(Geom2d_Curve) c2_rev = BRep_Tool::CurveOnSurface(
          TopoDS::Edge(edge.Oriented(TopAbs_REVERSED)), ff, first, last);
      pcurves.push_back({edge, true, c2_fwd, c2_rev, etol});
    } else {
      const Handle(Geom2d_Curve) c2 = BRep_Tool::CurveOnSurface(edge, ff, first, last);
      pcurves.push_back({edge, false, c2, Handle(Geom2d_Curve)(), etol});
    }
  }

  Handle(Geom_Surface) basis = surf;
  while (!Handle(Geom_RectangularTrimmedSurface)::DownCast(basis).IsNull()) {
    basis = Handle(Geom_RectangularTrimmedSurface)::DownCast(basis)->BasisSurface();
  }
  const Handle(Geom_Surface) shrunk_surf =
      new Geom_RectangularTrimmedSurface(basis, u0, u1, v0, v1);
  BRep_Builder builder;
  builder.UpdateFace(ff, shrunk_surf, loc, tol);
  for (const EdgePCurve& ep : pcurves) {
    const double use_tol = std::max(ep.etol, tol);
    if (ep.is_closed) {
      if (!ep.c2_fwd.IsNull() && !ep.c2_rev.IsNull()) {
        builder.UpdateEdge(ep.edge, ep.c2_fwd, ep.c2_rev, ff, use_tol);
      }
    } else if (!ep.c2_fwd.IsNull()) {
      builder.UpdateEdge(ep.edge, ep.c2_fwd, ff, use_tol);
    }
  }
  BRepLib::BuildCurves3d(copied);
  BRepTools::Update(copied);
  for (const EdgePCurve& ep : pcurves) {
    double first = 0.0, last = 0.0;
    if (ep.is_closed) {
      if (BRep_Tool::CurveOnSurface(TopoDS::Edge(ep.edge.Oriented(TopAbs_FORWARD)), ff, first, last)
              .IsNull() ||
          BRep_Tool::CurveOnSurface(TopoDS::Edge(ep.edge.Oriented(TopAbs_REVERSED)), ff, first,
                                    last)
              .IsNull()) {
        throw SurfaceRefusal{};
      }
    } else if (BRep_Tool::CurveOnSurface(ep.edge, ff, first, last).IsNull()) {
      throw SurfaceRefusal{};
    }
  }
  return copied;
}

std::vector<TopoDS_Shape> surface_isocurve_tools(const TopoDS_Face& face,
                                                 const double* const u_params,
                                                 const std::size_t u_count,
                                                 const double* const v_params,
                                                 const std::size_t v_count) {
  double u0 = 0.0, u1 = 0.0, v0 = 0.0, v1 = 0.0;
  BRepTools::UVBounds(face, u0, u1, v0, v1);
  const Handle(Geom_Surface) surf = BRep_Tool::Surface(face);
  if (surf.IsNull()) throw SurfaceRefusal{};
  double su0 = 0.0, su1 = 0.0, sv0 = 0.0, sv1 = 0.0;
  surf->Bounds(su0, su1, sv0, sv1);
  const double va = surf->IsVPeriodic() ? v0 : std::max(sv0, v0);
  const double vb = surf->IsVPeriodic() ? v1 : std::min(sv1, v1);
  const double ua = surf->IsUPeriodic() ? u0 : std::max(su0, u0);
  const double ub = surf->IsUPeriodic() ? u1 : std::min(su1, u1);
  std::vector<TopoDS_Shape> tools;
  tools.reserve(u_count + v_count);
  for (std::size_t i = 0; i < u_count; ++i) {
    const Handle(Geom_Curve) iso = surf->UIso(u_params[i]);
    if (iso.IsNull()) throw SurfaceRefusal{};
    BRepBuilderAPI_MakeEdge mk_e(iso, va, vb);
    if (!mk_e.IsDone()) throw SurfaceRefusal{};
    BRepBuilderAPI_MakeWire mk_w(mk_e.Edge());
    if (!mk_w.IsDone()) throw SurfaceRefusal{};
    tools.push_back(mk_w.Wire());
  }
  for (std::size_t i = 0; i < v_count; ++i) {
    const Handle(Geom_Curve) iso = surf->VIso(v_params[i]);
    if (iso.IsNull()) throw SurfaceRefusal{};
    BRepBuilderAPI_MakeEdge mk_e(iso, ua, ub);
    if (!mk_e.IsDone()) throw SurfaceRefusal{};
    BRepBuilderAPI_MakeWire mk_w(mk_e.Edge());
    if (!mk_w.IsDone()) throw SurfaceRefusal{};
    tools.push_back(mk_w.Wire());
  }
  return tools;
}

std::optional<TopoDS_Face> surface_match_piece(const std::vector<TopoDS_Face>& pieces,
                                               const double area, const double* const centroid,
                                               const std::size_t centroid_count) {
  std::optional<TopoDS_Face> best;
  double err = 0.0;
  for (const TopoDS_Face& p : pieces) {
    const double a = surface_signature_area(p);
    const auto centroid_error = [&](const gp_Pnt& c) {
      const double xyz[3] = {c.X(), c.Y(), c.Z()};
      double sum = 0.0;
      for (std::size_t i = 0; i < centroid_count; ++i) sum += std::abs(xyz[i] - centroid[i]);
      return sum;
    };
    double sum = centroid_error(surface_signature_centroid(p));
    // A signature persisted before #404 holds the old centroid of a knotted extrusion face.
    GProp_GProps legacy;
    if (legacy_surface_fingerprint(p, legacy, 1e-9)) {
      sum = std::min(sum, centroid_error(legacy.CentreOfMass()));
    }
    const double e = std::abs(a - area) + sum;
    if (!best || e < err) {
      best = p;
      err = e;
    }
  }
  if (!best || err > 1e-6 * std::max(1.0, std::abs(area))) {
    return std::nullopt;
  }
  return best;
}

}  // namespace

// occt_backend.make_pipe: a circle perpendicular to the rail's start, MakePipe along it.
extern "C" std::int32_t narwhal_occt_adapter_replay_pipe(void* const context,
                                                         const double radius) noexcept {
  return surface_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire rail = pop_wire(replay);
    const BRepAdaptor_CompCurve adaptor(rail);
    const double t0 = adaptor.FirstParameter();
    const gp_Pnt origin = adaptor.Value(t0);
    gp_Pnt ignored;
    gp_Vec tangent;
    adaptor.D1(t0, ignored, tangent);
    if (tangent.Magnitude() <= 0.0) return kPolicyRefused;
    const gp_Ax2 axis(origin, gp_Dir(tangent));
    const TopoDS_Wire profile =
        BRepBuilderAPI_MakeWire(BRepBuilderAPI_MakeEdge(new Geom_Circle(axis, radius)).Edge())
            .Wire();
    replay.stack.push_back(pipe_constant_tube(rail, profile));
    return kOk;
  });
}

// pipe_tapered (retired Python make_pipe_tapered). blend: 0 Global, 1 Local (Law_S), 2 other (Law_Linear,
// never the cone shortcut).
extern "C" std::int32_t narwhal_occt_adapter_replay_pipe_tapered(
    void* const context, const double r0, const double r1, const std::uint32_t blend) noexcept {
  if (blend > 2) return kInvalidArgument;
  return surface_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire rail = pop_wire(replay);
    const BRepAdaptor_CompCurve adaptor(rail);
    const double t0 = adaptor.FirstParameter(), t1 = adaptor.LastParameter();
    gp_Pnt origin;
    gp_Vec tangent;
    adaptor.D1(t0, origin, tangent);
    if (tangent.Magnitude() <= 0.0) return kPolicyRefused;
    const gp_Pnt end = adaptor.Value(t1);
    if (blend == 0 && surface_wire_is_straight(rail, origin, end)) {
      const double length = origin.Distance(end);
      const gp_Ax2 axis(origin, gp_Dir(gp_Vec(origin, end)));
      BRepPrimAPI_MakeCone cone(axis, r0, r1, length);
      replay.stack.push_back(cone.Cone().LateralFace());
      return kOk;
    }
    const TopoDS_Wire profile =
        BRepBuilderAPI_MakeWire(
            BRepBuilderAPI_MakeEdge(new Geom_Circle(gp_Ax2(origin, gp_Dir(tangent)), 1.0)).Edge())
            .Wire();
    Handle(Law_Function) law;
    if (blend == 1) {
      Handle(Law_S) s = new Law_S();
      s->Set(0.0, r0, 1.0, r1);
      law = s;
    } else {
      Handle(Law_Linear) l = new Law_Linear();
      l->Set(0.0, r0, 1.0, r1);
      law = l;
    }
    BRepOffsetAPI_MakePipeShell ps(rail);
    ps.SetMode(false);
    ps.SetTolerance(1e-7, 1e-7, 1e-4);
    ps.SetLaw(profile, law, false, false);
    ps.Build();
    if (!ps.IsDone()) return kKernelFailure;
    replay.stack.push_back(ps.Shape());
    return kOk;
  });
}

// Exact pipe closed at open ends by analytic OCCT hemispherical SPHERE faces.
extern "C" std::int32_t narwhal_occt_adapter_replay_pipe_round_cap(
    void* const context, const double r0, const double r1, const std::uint32_t blend) noexcept {
  if (blend > 2) return kInvalidArgument;
  return surface_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire rail = pop_wire(replay);
    replay.stack.push_back(
        pipe_cap_tube(rail, pipe_build_tube(rail, r0, r1, blend), r0, r1, 2));
    return kOk;
  });
}

// Exact pipe closed at open ends by planar caps (or closed-rail solid promotion).
extern "C" std::int32_t narwhal_occt_adapter_replay_pipe_flat_cap(
    void* const context, const double r0, const double r1, const std::uint32_t blend) noexcept {
  if (blend > 2) return kInvalidArgument;
  return surface_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire rail = pop_wire(replay);
    replay.stack.push_back(
        pipe_cap_tube(rail, pipe_build_tube(rail, r0, r1, blend), r0, r1, 1));
    return kOk;
  });
}

// Exact variable-radius pipe along rail through sorted (param, radius) stations.
// cap_mode: 0 None, 1 Flat, 2 Round.
extern "C" std::int32_t narwhal_occt_adapter_replay_pipe_stations(
    void* const context, const double* const params, const double* const radii,
    const std::size_t count, const std::uint32_t blend, const std::uint32_t cap_mode) noexcept {
  if (blend > 2 || cap_mode > 2 || count < 2 || params == nullptr || radii == nullptr) {
    return kInvalidArgument;
  }
  return surface_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire rail = pop_wire(replay);
    const TopoDS_Shape tube = pipe_build_tube_stations(rail, params, radii, count, blend);
    replay.stack.push_back(pipe_cap_tube(rail, tube, radii[0], radii[count - 1], cap_mode));
    return kOk;
  });
}

// A hollow pipe of two finished tubes along rail: both tubes with cap_mode 0, else the exact
// hollow solid. ro*/ri* are the walls' radii at the rail's ends. by_cut keeps the faces in the
// order that recipes without stations have always given (the cut of the two capped solids).
static TopoDS_Shape pipe_thick_of_tubes(const TopoDS_Wire& rail, const TopoDS_Shape& outer_tube,
                                        const TopoDS_Shape& inner_tube, const double ro0,
                                        const double ro1, const double ri0, const double ri1,
                                        const std::uint32_t cap_mode, const bool by_cut) {
  TopoDS_Compound walls;
  BRep_Builder builder;
  builder.MakeCompound(walls);
  builder.Add(walls, outer_tube);
  builder.Add(walls, inner_tube);
  if (cap_mode == 0) {
    return walls;
  }
  gp_Pnt p0, p1;
  gp_Vec v0, v1;
  bool closed = false;
  pipe_rail_end_frames(rail, p0, v0, p1, v1, closed);
  if (cap_mode == 2 || closed) {
    return pipe_boolean(pipe_cap_tube(rail, outer_tube, ro0, ro1, cap_mode),
                        pipe_cap_tube(rail, inner_tube, ri0, ri1, cap_mode), false);
  }
  if (by_cut) {
    const auto strict_cap = [](const TopoDS_Shape& tube) {
      return replay_airtight(tube) ? tube : cap_exact_candidate(tube, 1e-6);
    };
    try {
      const TopoDS_Shape outer_solid = strict_cap(outer_tube);
      const double overshoot = std::max(1e-2, 0.25 * std::max(ro0, ro1));
      const TopoDS_Shape ext0 =
          BRepPrimAPI_MakeCylinder(gp_Ax2(p0, gp_Dir(v0.Reversed())), ri0, overshoot).Shape();
      const TopoDS_Shape ext1 =
          BRepPrimAPI_MakeCylinder(gp_Ax2(p1, gp_Dir(v1)), ri1, overshoot).Shape();
      const TopoDS_Shape inner_solid =
          pipe_boolean(pipe_boolean(strict_cap(inner_tube), ext0, true), ext1, true);
      return pipe_boolean(outer_solid, inner_solid, false);
    } catch (const CapRefusal&) {
      // A freeform rail's tubes are too loose for Cap (see pipe_cap_tube).
    }
  }
  // OURS: the same solid is both walls closed by a flat ring at each end, without a cut.
  return pipe_sew_ends(walls, pipe_flat_end_face(p0, v0.Reversed(), ro0, ri0),
                       pipe_flat_end_face(p1, v1, ro1, ri1));
}

// Exact two-wall hollow pipe along rail. cap_mode: 0 None, 1 Flat, 2 Round.
extern "C" std::int32_t narwhal_occt_adapter_replay_pipe_thick(
    void* const context, const double ro0, const double ro1, const double ri0, const double ri1,
    const std::uint32_t blend, const std::uint32_t cap_mode) noexcept {
  if (blend > 2 || cap_mode > 2) return kInvalidArgument;
  return surface_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire rail = pop_wire(replay);
    replay.stack.push_back(pipe_thick_of_tubes(rail, pipe_build_tube(rail, ro0, ro1, blend),
                                               pipe_build_tube(rail, ri0, ri1, blend), ro0, ro1,
                                               ri0, ri1, cap_mode, true));
    return kOk;
  });
}

// Exact two-wall pipe whose walls follow their own radii at the same sorted stations.
extern "C" std::int32_t narwhal_occt_adapter_replay_pipe_thick_stations(
    void* const context, const double* const params, const double* const outer,
    const double* const inner, const std::size_t count, const std::uint32_t blend,
    const std::uint32_t cap_mode) noexcept {
  if (blend > 2 || cap_mode > 2 || count < 2 || params == nullptr || outer == nullptr ||
      inner == nullptr) {
    return kInvalidArgument;
  }
  return surface_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire rail = pop_wire(replay);
    const std::size_t last = count - 1;
    replay.stack.push_back(
        pipe_thick_of_tubes(rail, pipe_build_tube_stations(rail, params, outer, count, blend),
                            pipe_build_tube_stations(rail, params, inner, count, blend), outer[0],
                            outer[last], inner[0], inner[last], cap_mode, false));
    return kOk;
  });
}

// Independent invalid/open topology fixtures, not constructed by the bridge.
extern "C" int narwhal_occt_adapter_surfacing_fixture(
    std::uint32_t mode, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  try {
    const auto box = BRepPrimAPI_MakeBox(2.,3.,4.).Shape();
    ShapeMap faces;
    map_shapes(box, TopAbs_FACE, faces);
    BRepBuilderAPI_Sewing sewing(1e-7);
    for (int i = 1; i <= faces.Extent(); ++i)
      if (mode == 0 ? (i == 1 || i == 3) : i < faces.Extent()) sewing.Add(faces.FindKey(i));
    sewing.Perform();
    const auto shell = TopoDS::Shell(sewing.SewedShape());
    if (mode == 0) return copy_serialized(serialize_shape(shell),output,capacity,required);
    const auto solid = BRepBuilderAPI_MakeSolid(shell).Solid();
    return copy_serialized(serialize_shape(solid),output,capacity,required);
  } catch (...) { return kUnexpectedFailure; }
}

extern "C" int narwhal_occt_adapter_surface_affine_witness(
    const std::uint8_t* a, std::size_t na, const std::uint8_t* b, std::size_t nb,
    const double* matrix, double* error) noexcept {
  try {
    const auto face = [](const std::uint8_t* bytes, std::size_t length) {
      ShapeMap faces;
      map_shapes(deserialize_shape(bytes,length),TopAbs_FACE,faces);
      if (faces.Extent() != 1) throw std::invalid_argument("expected one face");
      return BRep_Tool::Surface(TopoDS::Face(faces.FindKey(1)));
    };
    const auto old = face(a,na), moved = face(b,nb);
    double u0,u1,v0,v1;
    old->Bounds(u0,u1,v0,v1);
    *error = 0.;
    for (const auto& sample : {std::array<double,2>{.17,.23}, {.62,.47}, {.83,.91}}) {
      const double u = u0+(u1-u0)*sample[0], v = v0+(v1-v0)*sample[1];
      const auto p = old->Value(u,v);
      const auto row = [&](int i) {
        const double* m = matrix+4*i;
        return m[0]*p.X()+m[1]*p.Y()+m[2]*p.Z()+m[3];
      };
      const double delta = gp_Pnt(row(0),row(1),row(2)).Distance(moved->Value(u,v));
      if (!std::isfinite(delta)) return 1;
      *error = std::max(*error,delta);
    }
    return 0;
  } catch (...) { return 1; }
}

// Freeform test oracle: evaluate input Bernstein polynomials and exact circle
// formulas independently of the wire builder and corrected-Frenet producer.
extern "C" int narwhal_occt_adapter_freeform_witness(
    const std::uint8_t* data, std::size_t length, std::uint32_t mode,
    const double* inputs, std::size_t count, const double* matrix, double* report) noexcept {
  try {
    const auto shape = deserialize_shape(data, length);
    if (mode == 2) return BRepAlgoAPI_Check(shape, true, true).IsValid() ? 0 : 1;
    ShapeMap faces, edges, solids;
    map_shapes(shape, TopAbs_FACE, faces);
    map_shapes(shape, TopAbs_EDGE, edges);
    map_shapes(shape, TopAbs_SOLID, solids);
    if (faces.Extent() != 1 || edges.Extent() != 4 || solids.Extent() != 0 ||
        !BRepCheck_Analyzer(shape).IsValid()) return 1;
    const auto surface = Handle(Geom_BSplineSurface)::DownCast(
        BRep_Tool::Surface(TopoDS::Face(faces.FindKey(1))));
    if (surface.IsNull() || surface->UDegree() != 2 || surface->VDegree() < 2 ||
        surface->NbUKnots() != 2 || (!surface->IsURational() && !surface->IsVRational())) return 2;
    for (int i = 2; i < surface->NbVKnots(); ++i)
      if (surface->VDegree() - surface->VMultiplicity(i) < 2) return 2;
    std::fill_n(report, 3, 0.);
    if (mode == 3) return 0;  // Topology/basis only, for the host command suite.
    const auto max_error = [](double& max, double value) {
      if (!std::isfinite(value)) throw std::invalid_argument("nonfinite oracle value");
      max = std::max(max, value);
    };
    if (mode == 1) {
      // Literal nonplanar cubic rail and its analytic first derivative.
      for (int j = 0; j <= 64; ++j) {
        const double t = j/64.;
        const gp_Pnt origin(6*t*t - 2*t*t*t, 3*t*t - 4*t*t*t, 9*t);
        const auto tangent = gp_Vec(12*t - 6*t*t, 6*t - 12*t*t, 9.).Normalized();
        for (int i = 0; i <= 16; ++i)
          max_error(report[0], std::abs(gp_Vec(origin, surface->Value(i/16.,t)).Dot(tangent)));
      }
      for (int k = 2; k < surface->NbVKnots(); ++k) {
        const double t = surface->VKnot(k);
        const double delta = std::min(t-surface->VKnot(k-1), surface->VKnot(k+1)-t)*1e-7;
        for (int i = 0; i <= 16; ++i) {
          const auto normal = [&](double v) {
            gp_Pnt p;
            gp_Vec du, dv;
            surface->D1(i/16., v, p, du, dv);
            return du.Crossed(dv);
          };
          const auto a = normal(t-delta), b = normal(t+delta);
          if (!(a.Magnitude() > 1e-6 && b.Magnitude() > 1e-6)) return 3;
          max_error(report[1], a.Angle(b));
        }
      }
      return 0;
    }
    const auto point = [&](const double* row, double u) {
      const double v = 1.-u;
      gp_Pnt p;
      if (row[0] == 0.) {
        const double t = row[1]+u*(row[2]-row[1]);
        const gp_Vec x(row[7],row[8],row[9]), n(row[10],row[11],row[12]);
        p = gp_Pnt(row[4],row[5],row[6]).Translated(
            (x.Multiplied(std::cos(t)) + n.Crossed(x).Multiplied(std::sin(t))).Multiplied(row[13]));
      } else {
        const int degree = row[0] == 2. ? 2 : 3;
        const std::array<double, 4> basis = degree == 2 ?
            std::array<double,4>{v*v,2*u*v,u*u,0.} : std::array<double,4>{v*v*v,3*u*v*v,3*u*u*v,u*u*u};
        gp_XYZ sum(0.,0.,0.);
        double weight = 0.;
        for (int i = 0; i <= degree; ++i) {
          const double* pole = row+4+4*i;
          const double w = basis[i]*pole[3];
          sum += gp_XYZ(pole[0],pole[1],pole[2])*w;
          weight += w;
        }
        p = gp_Pnt(sum/weight);
      }
      if (!matrix) return p;
      const auto row_value = [&](int i) {
        const double* m = matrix + 4*i;
        return m[0]*p.X()+m[1]*p.Y()+m[2]*p.Z()+m[3];
      };
      return gp_Pnt(row_value(0),row_value(1),row_value(2));
    };
    for (std::size_t j = 1; j < count; ++j) {
      const double* row = inputs + 20*j;
      const auto iso = surface->VIso(row[3]);
      for (int i = 0; i <= 128; ++i) {
        const auto expected = point(row, i/128.);
        GeomAPI_ProjectPointOnCurve along_iso(expected, iso);
        GeomAPI_ProjectPointOnSurf onto_surface(expected, surface);
        if (along_iso.NbPoints() == 0 || !onto_surface.IsDone() || onto_surface.NbPoints() == 0) return 3;
        max_error(report[0], along_iso.LowerDistance());
        max_error(report[1], onto_surface.LowerDistance());
      }
    }
    for (int i = 0; i <= 256; ++i) {
      const double u = i/256., t = inputs[1]+u*(inputs[2]-inputs[1]);
      max_error(report[2], point(inputs,u).Distance(surface->Value(0.,t)));
    }
    return 0;
  } catch (...) { return 3; }
}

// Negative fixture only: move one pole whose basis support misses every
// constrained station, then measure the actual boundary and interior geometry.
extern "C" int narwhal_occt_adapter_interior_corruption(
    const std::uint8_t* data, std::size_t length, std::uint8_t* output,
    std::size_t capacity, std::size_t* required, double* witness) noexcept {
  try {
    const auto shape = deserialize_shape(data, length);
    ShapeMap faces;
    map_shapes(shape, TopAbs_FACE, faces);
    if (faces.Extent() != 1) return kPolicyRefused;
    const auto source = Handle(Geom_BSplineSurface)::DownCast(
        BRep_Tool::Surface(TopoDS::Face(faces.FindKey(1))));
    if (source.IsNull() || source->NbUPoles() < 3) return kPolicyRefused;
    auto changed = Handle(Geom_BSplineSurface)::DownCast(source->Copy());
    constexpr std::array<double, 3> stations{0., .45, 1.};
    std::vector<double> full;
    for (int i = 1; i <= source->NbVKnots(); ++i)
      full.insert(full.end(), source->VMultiplicity(i), source->VKnot(i));
    int j = 2;
    for (; j < source->NbVPoles(); ++j) {
      if (full.at(j-1) > stations[0] && full.at(j+source->VDegree()) < stations[1]) break;
    }
    if (j == source->NbVPoles()) return kPolicyRefused;
    changed->SetPole(2, j, source->Pole(2, j).Translated(gp_Vec(.04, -.03, .02)), source->Weight(2, j));
    const auto distance = [&](double u, double v) {
      return source->Value(u, v).Distance(changed->Value(u, v));
    };
    for (double v : stations) for (int i = 0; i <= 64; ++i)
      if (!(distance(i/64., v) < 1e-12)) return kPolicyRefused;
    for (double u : {0., 1.}) for (int i = 0; i <= 128; ++i)
      if (!(distance(u, i/128.) < 1e-12)) return kPolicyRefused;
    *witness = 0.;
    for (int i = 0; i <= 256; ++i) *witness = std::max(*witness, distance(.5, i/256.));
    if (!(*witness > 1e-4)) return kPolicyRefused;
    BRepBuilderAPI_MakeFace maker(changed, 1e-7);
    if (!maker.IsDone()) return kKernelFailure;
    auto face = maker.Face();
    face.Orientation(shape.Orientation());
    return copy_serialized(serialize_shape(face), output, capacity, required);
  } catch (...) { return kUnexpectedFailure; }
}

// Independent coefficient oracle for exact Freeform persistence witnesses.
extern "C" int narwhal_occt_adapter_compare_surface_coefficients(
    const std::uint8_t* a, std::size_t na, const std::uint8_t* b, std::size_t nb,
    const double* matrix, double* errors) noexcept {
  try {
    const auto support = [](const std::uint8_t* bytes, std::size_t size) {
      auto shape = deserialize_shape(bytes, size);
      ShapeMap faces;
      map_shapes(shape, TopAbs_FACE, faces);
      if (faces.Extent() != 1) return Handle(Geom_BSplineSurface){};
      return Handle(Geom_BSplineSurface)::DownCast(
          BRep_Tool::Surface(TopoDS::Face(faces.FindKey(1))));
    };
    const auto actual = support(a, na), expected = support(b, nb);
    if (actual.IsNull() || expected.IsNull()) return 1;
    if (actual->UDegree() != expected->UDegree() || actual->VDegree() != expected->VDegree() ||
        actual->NbUPoles() != expected->NbUPoles() || actual->NbVPoles() != expected->NbVPoles() ||
        actual->IsUPeriodic() != expected->IsUPeriodic() || actual->IsVPeriodic() != expected->IsVPeriodic() ||
        actual->NbUKnots() != expected->NbUKnots() || actual->NbVKnots() != expected->NbVKnots()) return 1;
    for (int i = 1; i <= actual->NbUKnots(); ++i) {
      if (actual->UMultiplicity(i) != expected->UMultiplicity(i)) return 1;
      if (!(std::abs(actual->UKnot(i) - expected->UKnot(i)) < 1e-12)) return 2;
    }
    for (int i = 1; i <= actual->NbVKnots(); ++i) {
      if (actual->VMultiplicity(i) != expected->VMultiplicity(i)) return 1;
      if (!(std::abs(actual->VKnot(i) - expected->VKnot(i)) < 1e-12)) return 2;
    }
    errors[0] = errors[1] = 0.;
    for (int u = 1; u <= actual->NbUPoles(); ++u) for (int v = 1; v <= actual->NbVPoles(); ++v) {
      const auto p = expected->Pole(u, v);
      gp_Pnt target = p;
      if (matrix) for (int k = 0; k < 3; ++k) {
        const auto* row = matrix + 4*k;
        target.SetCoord(k+1, row[0]*p.X() + row[1]*p.Y() + row[2]*p.Z() + row[3]);
      }
      const double pole = target.Distance(actual->Pole(u, v));
      const double weight = std::abs(actual->Weight(u, v)/actual->Weight(1, 1) -
                                    expected->Weight(u, v)/expected->Weight(1, 1));
      if (!std::isfinite(pole) || !std::isfinite(weight)) return 3;
      errors[0] = std::max(errors[0], pole);
      errors[1] = std::max(errors[1], weight);
    }
    errors[2] = static_cast<double>(actual->NbUPoles()) * actual->NbVPoles();
    return 0;
  } catch (...) { return 3; }
}

// Regression witness for the rejected multi-section PipeShell Sweep1 candidate.
// Measure the surface independently of PipeShell's reported fit error.
extern "C" std::int32_t narwhal_occt_adapter_pipeshell_section_witness(
    const double* rail, const double* sections, const double* stations, double* output) noexcept {
  try {
    const auto wire = [](const double* xyz, int degree, bool rational) {
      TColgp_Array1OfPnt poles(1, degree + 1);
      TColStd_Array1OfReal weights(1, degree + 1), knots(1, 2);
      TColStd_Array1OfInteger multiplicities(1, 2);
      for (int i = 0; i <= degree; ++i) {
        poles.SetValue(i + 1, gp_Pnt(xyz[3*i], xyz[3*i+1], xyz[3*i+2]));
        weights.SetValue(i + 1, rational && i == 1 ? std::sqrt(.5) : 1.);
      }
      knots.SetValue(1, 0.);
      knots.SetValue(2, 1.);
      multiplicities.Init(degree + 1);
      Handle(Geom_BSplineCurve) curve =
          new Geom_BSplineCurve(poles, weights, knots, multiplicities, degree);
      return BRepBuilderAPI_MakeWire(BRepBuilderAPI_MakeEdge(curve).Edge()).Wire();
    };
    const auto spine = wire(rail, 3, false);
    TopExp_Explorer edge(spine, TopAbs_EDGE);
    const BRepAdaptor_Curve path(TopoDS::Edge(edge.Current()));
    BRepOffsetAPI_MakePipeShell pipe(spine);
    pipe.SetMode(false);
    pipe.SetTolerance(1e-7, 1e-7, 1e-6);
    pipe.SetMaxDegree(8);
    pipe.SetMaxSegments(64);
    std::array<TopoDS_Wire, 4> inputs;
    inputs[3] = spine;
    for (int i = 0; i < 3; ++i) {
      inputs[i] = wire(sections + 9*i, 2, true);
      pipe.Add(inputs[i], BRepBuilderAPI_MakeVertex(path.Value(stations[i])).Vertex(), false, false);
    }
    pipe.Build();
    if (!pipe.IsDone()) return kKernelFailure;
    TopExp_Explorer face(pipe.Shape(), TopAbs_FACE);
    if (!face.More()) return kKernelFailure;
    const auto surface = BRep_Tool::Surface(TopoDS::Face(face.Current()));
    output[0] = pipe.ErrorOnSurface();
    for (int i = 0; i < 4; ++i) {
      TopExp_Explorer input(inputs[i], TopAbs_EDGE);
      const BRepAdaptor_Curve curve(TopoDS::Edge(input.Current()));
      double residual = 0.;
      for (int j = 0; j <= 64; ++j) {
        GeomAPI_ProjectPointOnSurf projection(curve.Value(j / 64.), surface);
        if (!projection.IsDone() || projection.NbPoints() == 0) return kKernelFailure;
        residual = std::max(residual, projection.LowerDistance());
      }
      output[i+1] = residual;
    }
    return kOk;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

namespace {
// Every pole of every edge lies on the chord of the spine: the sweep to a point is then a
// cone over the section, which ruled mode builds exactly.
bool sweep_spine_straight(const TopoDS_Wire& spine, const gp_Pnt& from, const gp_Pnt& to) {
  if (from.Distance(to) <= 1e-9) return false;
  const gp_Lin chord(from, gp_Dir(gp_Vec(from, to)));
  for (TopExp_Explorer it(spine, TopAbs_EDGE); it.More(); it.Next()) {
    double first = 0.0;
    double last = 0.0;
    const Handle(Geom_Curve) curve = BRep_Tool::Curve(TopoDS::Edge(it.Current()), first, last);
    if (curve.IsNull()) return false;
    const Handle(Geom_BSplineCurve) poles =
        GeomConvert::CurveToBSplineCurve(new Geom_TrimmedCurve(curve, first, last));
    for (int i = 1; i <= poles->NbPoles(); ++i) {
      if (chord.Distance(poles->Pole(i)) > 1e-9) return false;
    }
  }
  return true;
}

// How far `shape` is from the apex and from points on the section it starts with.
double sweep_point_residual(const TopoDS_Shape& shape, const TopoDS_Wire& section,
                            const gp_Pnt& apex) {
  std::vector<gp_Pnt> points{apex};
  for (TopExp_Explorer it(section, TopAbs_EDGE); it.More(); it.Next()) {
    const BRepAdaptor_Curve curve(TopoDS::Edge(it.Current()));
    for (int i = 0; i <= 16; ++i) {
      points.push_back(curve.Value(curve.FirstParameter() +
                                   (curve.LastParameter() - curve.FirstParameter()) * i / 16.0));
    }
  }
  double worst = 0.0;
  for (const gp_Pnt& p : points) {
    BRepExtrema_DistShapeShape gap(BRepBuilderAPI_MakeVertex(p).Vertex(), shape);
    if (!gap.IsDone()) throw SurfaceKernelFailure{};
    worst = std::max(worst, gap.Value());
  }
  return worst;
}
}  // namespace

// sweep1 (retired Python make_sweep1): pops section then rail. binormal null = CorrectedFrenet.
// `start` / `end` (at most one): the surface ends in that point, which is the rail's own start
// or end. OCCT takes a vertex as the last section; on a straight rail the result is the exact
// ruled surface (a true cone for a circle).
extern "C" std::int32_t narwhal_occt_adapter_replay_sweep1(void* const context,
                                                           const double* const binormal,
                                                           const double* const start,
                                                           const double* const end) noexcept {
  if (start != nullptr && end != nullptr) return kInvalidArgument;
  return surface_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire profile = pop_wire(replay);
    const TopoDS_Wire spine = pop_wire(replay);
    if (start != nullptr || end != nullptr) {
      const double* const at = start != nullptr ? start : end;
      const gp_Pnt apex(at[0], at[1], at[2]);
      const BRepAdaptor_CompCurve path(spine);
      const gp_Pnt first = path.Value(path.FirstParameter());
      const gp_Pnt last = path.Value(path.LastParameter());
      if (apex.Distance(start != nullptr ? first : last) > 1e-6) throw SurfaceRefusal{};
      const TopoDS_Vertex tip = BRepBuilderAPI_MakeVertex(apex).Vertex();
      TopoDS_Shape out;
      if (sweep_spine_straight(spine, first, last)) {
        BRepOffsetAPI_ThruSections maker(false, /*ruled=*/true, 1e-6);
        maker.CheckCompatibility(false);
        maker.AddWire(profile);
        maker.AddVertex(tip);
        maker.Build();
        if (!maker.IsDone()) return kKernelFailure;
        out = maker.Shape();
      } else {
        BRepOffsetAPI_MakePipeShell ps(spine);
        if (binormal == nullptr) {
          ps.SetMode(false);
        } else {
          ps.SetMode(gp_Dir(binormal[0], binormal[1], binormal[2]));
        }
        ps.SetTolerance(1e-7, 1e-7, 1e-4);
        ps.Add(profile);
        ps.Add(tip);
        ps.Build();
        if (!ps.IsDone()) return kKernelFailure;
        out = ps.Shape();
      }
      if (!replay_valid(out) || sweep_point_residual(out, profile, apex) > 1e-6) {
        throw SurfaceRefusal{};
      }
      replay.stack.push_back(out);
      return kOk;
    }
    BRepOffsetAPI_MakePipeShell ps(spine);
    if (binormal == nullptr) {
      ps.SetMode(false);
    } else {
      ps.SetMode(gp_Dir(binormal[0], binormal[1], binormal[2]));
    }
    ps.SetTolerance(1e-7, 1e-7, 1e-4);
    ps.Add(profile);
    ps.Build();
    if (!ps.IsDone()) return kKernelFailure;
    replay.stack.push_back(ps.Shape());
    return kOk;
  });
}

// edge_surface (retired Python make_edge_surface). Per curve the wires are [whole, segment...]; segments[i]
// is how many segment wires follow curve i (0 unless it is a joined curve).
extern "C" std::int32_t narwhal_occt_adapter_replay_edge_surface(
    void* const context, const std::size_t count, const std::uint32_t* const segments) noexcept {
  if (segments == nullptr || count < 3 || count > 4) return kInvalidArgument;
  return surface_guard(context, [&](RecipeReplay& replay) {
    std::size_t total = 0;
    for (std::size_t i = 0; i < count; ++i) total += 1 + segments[i];
    if (replay.wires.size() < total) return kInvalidArgument;
    std::size_t k = replay.wires.size() - total;
    const std::size_t first = k;
    std::vector<Handle(Geom_BSplineCurve)> bs;
    for (std::size_t i = 0; i < count; ++i) {
      const TopoDS_Wire whole = replay.wires[k++];
      std::vector<TopoDS_Wire> parts(replay.wires.begin() + static_cast<std::ptrdiff_t>(k),
                                     replay.wires.begin() + static_cast<std::ptrdiff_t>(k + segments[i]));
      k += segments[i];
      bs.push_back(surface_bspline_any(whole, parts, segments[i] > 0));
    }
    replay.wires.resize(first);
    const GeomFill_FillingStyle style = GeomFill_StretchStyle;
    Handle(Geom_BSplineSurface) surf;
    if (count == 3) {
      GeomFill_BSplineCurves filler(bs[0], bs[1], bs[2], style);
      surf = filler.Surface();
    } else {
      GeomFill_BSplineCurves filler(bs[0], bs[1], bs[2], bs[3], style);
      surf = filler.Surface();
    }
    replay.stack.push_back(BRepBuilderAPI_MakeFace(surf, 1e-7).Face());
    return kOk;
  });
}

// occt_backend.make_shell. `remove` is sorted, unique and non-empty (validated by Rust).
extern "C" std::int32_t narwhal_occt_adapter_replay_shell(void* const context,
                                                          const std::int64_t* const remove,
                                                          const std::size_t count,
                                                          const double thickness) noexcept {
  if (remove == nullptr || count == 0) return kInvalidArgument;
  return surface_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Shape shape = pop_shape(replay);
    const std::vector<TopoDS_Face> faces = surface_unique_faces(shape);
    if (count >= faces.size()) return kPolicyRefused;  // leave at least one face
    if (remove[0] < 1 || remove[count - 1] > static_cast<std::int64_t>(faces.size())) {
      return kPolicyRefused;  // face index out of range
    }
    TopTools_ListOfShape list;
    for (std::size_t i = 0; i < count; ++i) list.Append(faces[remove[i] - 1]);
    BRepOffsetAPI_MakeThickSolid mk;
    mk.MakeThickSolidByJoin(shape, list, -thickness, 1e-6);
    mk.Build();
    if (!mk.IsDone()) return kKernelFailure;
    const TopoDS_Shape out = surface_outward(mk.Shape());
    // A silent no-op (walls would cross) neither removes volume nor adds inner faces.
    if (surface_unique_faces(out).size() <= faces.size() ||
        replay_volume(out) >= replay_volume(shape) * (1 - 1e-9)) {
      return kPolicyRefused;
    }
    replay.stack.push_back(out);
    return kOk;
  });
}

// occt_backend.make_thick_surface (OffsetSrf Solid=Yes).
extern "C" std::int32_t narwhal_occt_adapter_replay_thick_surface(void* const context,
                                                                  const double distance) noexcept {
  return surface_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Shape shape = pop_shape(replay);
    BRepOffsetAPI_MakeThickSolid mk;
    mk.MakeThickSolidBySimple(shape, distance);
    mk.Build();
    if (!mk.IsDone()) return kKernelFailure;
    replay.stack.push_back(surface_outward(mk.Shape()));
    return kOk;
  });
}

// OffsetSrf on joined polysurfaces and closed solids
// (sharp corner mode). A closed solid offsets to the offset closed solid (no hollow
// cavity); an open polysurface thickens into a closed solid when solid != 0.
extern "C" std::int32_t narwhal_occt_adapter_replay_offset(void* const context,
                                                           const double distance,
                                                           const std::uint32_t solid) noexcept {
  if (solid > 1) return kInvalidArgument;
  return surface_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Shape shape = pop_shape(replay);
    const bool is_closed_input = replay_airtight(shape);
    const bool thickening = (!is_closed_input) && (solid != 0);
    const bool expect_closed = is_closed_input || thickening;
    BRepOffset_MakeOffset mk;
    mk.Initialize(shape, distance, 1e-6, BRepOffset_Skin, Standard_False, Standard_False,
                  GeomAbs_Intersection, thickening ? Standard_True : Standard_False);
    mk.MakeOffsetShape();
    if (!mk.IsDone()) return kKernelFailure;
    TopoDS_Shape out = mk.Shape();
    if (expect_closed && out.ShapeType() == TopAbs_SHELL) {
      BRepBuilderAPI_MakeSolid make_solid(TopoDS::Shell(out));
      if (!make_solid.IsDone()) return kPolicyRefused;
      out = make_solid.Solid();
    }
    if (expect_closed) {
      out = surface_outward(out);
    }
    if (!BRepCheck_Analyzer(out).IsValid()) return kPolicyRefused;
    if (expect_closed && (!replay_airtight(out) || replay_volume(out) <= 0.0)) {
      return kPolicyRefused;
    }
    replay.stack.push_back(out);
    return kOk;
  });
}

// occt_backend.make_polyhedron. indices are 0-based and range-checked by Rust.
extern "C" std::int32_t narwhal_occt_adapter_replay_polyhedron(
    void* const context, const double* const vertices, const std::size_t vertex_count,
    const std::uint32_t* const face_loops, const std::size_t face_count,
    const std::uint32_t* const loop_sizes, const std::uint32_t* const indices,
    const std::uint32_t open) noexcept {
  if (vertices == nullptr || face_loops == nullptr || loop_sizes == nullptr ||
      indices == nullptr || face_count == 0 || open > 1) {
    return kInvalidArgument;
  }
  return surface_guard(context, [&](RecipeReplay& replay) {
    std::vector<gp_Pnt> pts;
    for (std::size_t i = 0; i < vertex_count; ++i) {
      pts.emplace_back(vertices[3 * i], vertices[3 * i + 1], vertices[3 * i + 2]);
    }
    std::size_t loop = 0, corner = 0;
    auto wire = [&]() {
      BRepBuilderAPI_MakePolygon poly;
      for (std::uint32_t j = 0; j < loop_sizes[loop]; ++j) {
        const std::uint32_t index = indices[corner++];
        if (index >= vertex_count) throw std::invalid_argument("vertex index");
        poly.Add(pts[index]);
      }
      ++loop;
      poly.Close();
      if (!poly.IsDone()) throw SurfaceRefusal{};  // corners do not make a polygon
      return poly.Wire();
    };
    BRepBuilderAPI_Sewing sew(1e-7);
    for (std::size_t f = 0; f < face_count; ++f) {
      const std::uint32_t loops = face_loops[f];
      BRepBuilderAPI_MakeFace mk(wire(), true);
      if (!mk.IsDone()) return kPolicyRefused;  // corners are not in one plane
      for (std::uint32_t h = 1; h < loops; ++h) mk.Add(wire());
      TopoDS_Face face = mk.Face();
      if (loops > 1) {
        ShapeFix_Face fix(face);
        fix.FixOrientation();
        fix.Perform();
        face = fix.Face();
      }
      sew.Add(face);
    }
    sew.Perform();
    const TopoDS_Shape sewed = sew.SewedShape();
    if (sewed.ShapeType() != TopAbs_SHELL) return kPolicyRefused;
    const TopoDS_Shell shell = TopoDS::Shell(sewed);
    if (open == 1) {
      if (!replay_valid(shell)) return kPolicyRefused;
      if (BRepBuilderAPI_MakeSolid(shell).IsDone() &&
          replay_airtight(BRepBuilderAPI_MakeSolid(shell).Solid())) {
        return kPolicyRefused;  // an open polyhedron's faces close into a solid
      }
      replay.stack.push_back(shell);
      return kOk;
    }
    TopoDS_Solid solid = BRepBuilderAPI_MakeSolid(shell).Solid();
    if (!replay_airtight(solid)) return kPolicyRefused;
    if (replay_volume(solid) < 0.0) solid = TopoDS::Solid(solid.Reversed());
    if (!BRepAlgoAPI_Check(solid).IsValid()) return kPolicyRefused;
    replay.stack.push_back(solid);
    return kOk;
  });
}

// occt_backend.split_piece of the operand's ONE face by the last `curve_count` wires. When
// `all_pieces == 1`, pushes a TopoDS_Compound of every seam-merged piece (the live SplitSrf
// producer, so producer and replay share one native implementation; the face itself when
// nothing separates it); otherwise pushes the single piece matching `area`/`centroid`.
extern "C" std::int32_t narwhal_occt_adapter_replay_split_piece(
    void* const context, const std::size_t curve_count, const double* const normals,
    const std::uint32_t* const has_normal, const std::uint32_t all_pieces, const double area,
    const double* const centroid, const std::size_t centroid_count) noexcept {
  if ((curve_count > 0 && (normals == nullptr || has_normal == nullptr)) || all_pieces > 1 ||
      (centroid_count > 0 && centroid == nullptr) || centroid_count > 3) {
    return kInvalidArgument;
  }
  return surface_guard(context, [&](RecipeReplay& replay) {
    if (replay.wires.size() < curve_count) return kInvalidArgument;
    const std::size_t first = replay.wires.size() - curve_count;
    const std::vector<TopoDS_Wire> wires(replay.wires.begin() + static_cast<std::ptrdiff_t>(first),
                                         replay.wires.end());
    replay.wires.resize(first);
    const std::vector<TopoDS_Face> base = surface_unique_faces(pop_shape(replay));
    if (base.size() != 1) return kPolicyRefused;  // the surface must be ONE face
    const TopoDS_Face& face = base[0];
    const std::vector<TopoDS_Shape> tools =
        surface_curve_tools(face, wires, normals, has_normal);
    const std::vector<TopoDS_Face> pieces =
        surface_merge_seam_pieces(face, surface_split_face(face, tools));
    if (all_pieces == 1) {
      TopoDS_Compound comp;
      BRep_Builder b;
      b.MakeCompound(comp);
      if (pieces.size() < 2) {
        b.Add(comp, face);
      } else {
        for (const TopoDS_Face& p : pieces) b.Add(comp, p);
      }
      replay.stack.push_back(comp);
      return kOk;
    }
    const std::optional<TopoDS_Face> best =
        surface_match_piece(pieces, area, centroid, centroid_count);
    if (!best) {
      return kPolicyRefused;  // the split piece could not be found again
    }
    replay.stack.push_back(*best);
    return kOk;
  });
}

// How each of the top `curve_count` wires meets the operand's ONE face (occt_backend.
// curve_tools_on_face's report), one code per curve into `codes` (see surface_curve_tools).
// Pops the wires and the face; the split itself is replayed by split_piece.
extern "C" std::int32_t narwhal_occt_adapter_replay_split_report(
    void* const context, const std::size_t curve_count, const double* const normals,
    const std::uint32_t* const has_normal, std::uint8_t* const codes) noexcept {
  if (curve_count > 0 && (normals == nullptr || has_normal == nullptr || codes == nullptr)) {
    return kInvalidArgument;
  }
  return surface_guard(context, [&](RecipeReplay& replay) {
    if (replay.wires.size() < curve_count) return kInvalidArgument;
    const std::size_t first = replay.wires.size() - curve_count;
    const std::vector<TopoDS_Wire> wires(replay.wires.begin() + static_cast<std::ptrdiff_t>(first),
                                         replay.wires.end());
    replay.wires.resize(first);
    const std::vector<TopoDS_Face> base = surface_unique_faces(pop_shape(replay));
    if (base.size() != 1) return kPolicyRefused;  // the surface must be ONE face
    std::vector<std::uint8_t> how;
    surface_curve_tools(base[0], wires, normals, has_normal, &how);
    if (how.size() != curve_count) return kKernelFailure;
    std::copy(how.begin(), how.end(), codes);
    return kOk;
  });
}

// Split the operand's ONE face along exact constant-U (`u_params`) and constant-V (`v_params`)
// isocurves. When `all_pieces == 1`, pushes a TopoDS_Compound of all resulting faces (used by
// the live producer so producer and replay share one native implementation); otherwise pushes
// the single face matching `area`/`centroid`.
extern "C" std::int32_t narwhal_occt_adapter_replay_split_isocurve_piece(
    void* const context, const double* const u_params, const std::size_t u_count,
    const double* const v_params, const std::size_t v_count, const std::uint32_t shrink,
    const std::uint32_t all_pieces, const double area, const double* const centroid,
    const std::size_t centroid_count) noexcept {
  if ((u_count > 0 && u_params == nullptr) || (v_count > 0 && v_params == nullptr) ||
      (u_count == 0 && v_count == 0) || shrink > 1 || all_pieces > 1 ||
      (all_pieces == 0 && centroid_count > 0 && centroid == nullptr) || centroid_count > 3) {
    return kInvalidArgument;
  }
  return surface_guard(context, [&](RecipeReplay& replay) {
    const std::vector<TopoDS_Face> base = surface_unique_faces(pop_shape(replay));
    if (base.size() != 1) return kPolicyRefused;  // the surface must be ONE face
    const TopoDS_Face& face = base[0];
    const std::vector<TopoDS_Shape> tools =
        surface_isocurve_tools(face, u_params, u_count, v_params, v_count);
    const std::vector<TopoDS_Face> pieces =
        surface_merge_seam_pieces(face, surface_split_face(face, tools));
    if (all_pieces == 1) {
      TopoDS_Compound comp;
      BRep_Builder b;
      b.MakeCompound(comp);
      if (pieces.size() < 2) {
        b.Add(comp, face);
      } else {
        for (const TopoDS_Face& p : pieces) {
          b.Add(comp, shrink == 1 ? surface_shrink_face(p) : p);
        }
      }
      replay.stack.push_back(comp);
      return kOk;
    }
    if (pieces.size() < 2) return kPolicyRefused;
    const std::optional<TopoDS_Face> best =
        surface_match_piece(pieces, area, centroid, centroid_count);
    if (!best) return kPolicyRefused;
    replay.stack.push_back(shrink == 1 ? surface_shrink_face(*best) : *best);
    return kOk;
  });
}

// Shrink the top single-face shape on the replay stack to its active trim UV bounds.
extern "C" std::int32_t narwhal_occt_adapter_replay_shrink_top(void* const context) noexcept {
  return surface_guard(context, [&](RecipeReplay& replay) {
    const std::vector<TopoDS_Face> faces = surface_unique_faces(pop_shape(replay));
    if (faces.size() != 1) return kPolicyRefused;
    replay.stack.push_back(surface_shrink_face(faces[0]));
    return kOk;
  });
}

// ---------------------------------------------------------------------------------------
// loft. Rust (recipe_surfaces.rs) validates the options, plans the V rows and computes the
// exact control net; this half only reads the exact section curves and builds OCCT faces.
// No step samples or approximates: Profiler compatibility is degree elevation,
// reparametrisation and knot insertion (exact), and the net goes into OCCT verbatim.

#include <GeomFill_Profiler.hxx>

namespace {

// One exact B-spline per section wire: a single edge converts directly, a multi-edge wire
// (polyline, polycurve) is joined edge by edge in wire order. Never periodic, so every
// section shares one clamped U parametrisation after Profiler.
Handle(Geom_BSplineCurve) loft_section_bspline(const TopoDS_Wire& wire) {
  std::optional<GeomConvert_CompCurveToBSplineCurve> joiner;
  for (BRepTools_WireExplorer we(wire); we.More(); we.Next()) {
    const TopoDS_Edge& edge = we.Current();
    double first = 0.0, last = 0.0;
    const Handle(Geom_Curve) c = BRep_Tool::Curve(edge, first, last);
    if (c.IsNull()) throw SurfaceRefusal{};
    Handle(Geom_BSplineCurve) bs = GeomConvert::CurveToBSplineCurve(new Geom_TrimmedCurve(c, first, last));
    if (bs->IsPeriodic()) {
      bs->SetNotPeriodic();
    }
    if (edge.Orientation() == TopAbs_REVERSED) bs->Reverse();
    if (!joiner) {
      joiner.emplace(bs);
    } else if (!joiner->Add(bs, 1e-7, true)) {
      throw SurfaceRefusal{};
    }
  }
  if (!joiner) throw SurfaceRefusal{};
  Handle(Geom_BSplineCurve) out = joiner->BSplineCurve();
  if (out->IsPeriodic()) out->SetNotPeriodic();
  return out;
}

std::vector<Handle(Geom_BSplineCurve)> loft_compatible(const RecipeReplay& replay, const std::size_t count) {
  if (count == 0 || replay.wires.size() < count) throw std::invalid_argument("loft sections");
  GeomFill_Profiler profiler;
  for (std::size_t i = replay.wires.size() - count; i < replay.wires.size(); ++i) {
    profiler.AddCurve(loft_section_bspline(replay.wires[i]));
  }
  profiler.Perform(1e-12);
  std::vector<Handle(Geom_BSplineCurve)> out;
  for (int i = 1; i <= static_cast<int>(count); ++i) {
    // Profiler's curves are the compatible copies; read them back through the poles API.
    const Handle(Geom_BSplineCurve) c = Handle(Geom_BSplineCurve)::DownCast(profiler.Curve(i));
    if (c.IsNull()) throw SurfaceKernelFailure{};
    out.push_back(c);
  }
  return out;
}

void loft_flat_to_knots(const double* flat, const std::size_t n, NCollection_Array1<double>*& knots,
                        NCollection_Array1<int>*& mults) {
  std::vector<double> k;
  std::vector<int> m;
  for (std::size_t i = 0; i < n; ++i) {
    if (!std::isfinite(flat[i])) throw std::invalid_argument("knot");
    if (!k.empty() && flat[i] < k.back()) throw std::invalid_argument("knot order");
    if (!k.empty() && flat[i] == k.back()) {
      ++m.back();
    } else {
      k.push_back(flat[i]);
      m.push_back(1);
    }
  }
  knots = new NCollection_Array1<double>(1, static_cast<int>(k.size()));
  mults = new NCollection_Array1<int>(1, static_cast<int>(m.size()));
  for (std::size_t i = 0; i < k.size(); ++i) {
    knots->SetValue(static_cast<int>(i + 1), k[i]);
    mults->SetValue(static_cast<int>(i + 1), m[i]);
  }
}

// A shell (or face) that bounds a region becomes a solid; anything else is refused.
TopoDS_Shape loft_solid_from_closed(const TopoDS_Shape& shape) {
  TopoDS_Shell shell;
  TopExp_Explorer shells(shape, TopAbs_SHELL);
  if (shells.More()) {
    shell = TopoDS::Shell(shells.Current());
  } else {
    // Sewing one face that closes on itself returns the face, not a shell.
    BRep_Builder builder;
    builder.MakeShell(shell);
    for (TopExp_Explorer f(shape, TopAbs_FACE); f.More(); f.Next()) builder.Add(shell, f.Current());
    shell.Closed(BRep_Tool::IsClosed(shell));
  }
  BRepBuilderAPI_MakeSolid make(shell);
  if (!make.IsDone()) throw SurfaceKernelFailure{};
  TopoDS_Shape solid = make.Solid();
  BRepLib::OrientClosedSolid(TopoDS::Solid(solid));
  return solid;
}

}  // namespace

// Reads (does not pop) the last `count` section wires and writes them compatible:
// info = [degree, poles per section, flat U knots, closed flags bitwise-AND, rational].
// poles = section-major (x, y, z, w) Euclidean with weights; knots = flat U knots.
// When a capacity is too small only `info` is written (the caller sizes and calls again).
extern "C" std::int32_t narwhal_occt_adapter_loft_sections(
    void* const context, const std::size_t count, std::uint64_t* const info, double* const poles,
    const std::size_t pole_capacity, double* const knots, const std::size_t knot_capacity,
    std::uint8_t* const closed) noexcept {
  if (info == nullptr || closed == nullptr) return kInvalidArgument;
  return surface_guard(context, [&](RecipeReplay& replay) {
    const std::vector<Handle(Geom_BSplineCurve)> curves = loft_compatible(replay, count);
    const int np = curves[0]->NbPoles();
    const NCollection_Array1<double>& flat = curves[0]->KnotSequence();
    bool rational = false;
    for (const auto& c : curves) {
      if (c->NbPoles() != np || c->Degree() != curves[0]->Degree()) throw SurfaceKernelFailure{};
      rational = rational || c->IsRational();
    }
    info[0] = static_cast<std::uint64_t>(curves[0]->Degree());
    info[1] = static_cast<std::uint64_t>(np);
    info[2] = static_cast<std::uint64_t>(flat.Length());
    info[3] = 0;
    info[4] = rational ? 1U : 0U;
    for (std::size_t i = 0; i < count; ++i) {
      closed[i] = BRep_Tool::IsClosed(replay.wires[replay.wires.size() - count + i]) ? 1U : 0U;
    }
    const std::size_t need = count * static_cast<std::size_t>(np) * 4;
    if (poles == nullptr || knots == nullptr || pole_capacity < need ||
        knot_capacity < static_cast<std::size_t>(flat.Length())) {
      return kOk;
    }
    // The U knot vectors must agree EXACTLY or one surface cannot carry all sections.
    for (const auto& c : curves) {
      const NCollection_Array1<double>& other = c->KnotSequence();
      if (other.Length() != flat.Length()) throw SurfaceKernelFailure{};
      for (int i = other.Lower(); i <= other.Upper(); ++i) {
        if (std::abs(other(i) - flat(i)) > 1e-12) throw SurfaceKernelFailure{};
      }
    }
    for (int i = flat.Lower(); i <= flat.Upper(); ++i) knots[i - flat.Lower()] = flat(i);
    std::size_t k = 0;
    for (const auto& c : curves) {
      for (int i = 1; i <= np; ++i) {
        const gp_Pnt p = c->Pole(i);
        poles[k++] = p.X();
        poles[k++] = p.Y();
        poles[k++] = p.Z();
        poles[k++] = c->Weight(i);
      }
    }
    info[3] = 1;  // data written
    return kOk;
  });
}

// Builds the lofted face from a net computed in Rust and pops the `count` section wires.
// poles: nu * nv points, U-major ((i * nv + j) * 4 = x, y, z, w; Euclidean x, y, z).
// A Closed=Yes net wraps in V, so OCCT's MakeFace already joins its V ends with a seam
// (MEASURED: sewing them as well changed nothing); cap: make a solid.
extern "C" std::int32_t narwhal_occt_adapter_replay_loft_net(
    void* const context, const std::size_t count, const std::uint32_t degree_u,
    const std::uint32_t degree_v, const std::size_t nu, const std::size_t nv,
    const double* const poles, const double* const flat_u, const std::size_t n_flat_u,
    const double* const flat_v, const std::size_t n_flat_v, const std::uint32_t cap) noexcept {
  if (poles == nullptr || flat_u == nullptr || flat_v == nullptr || nu < 2 || nv < 2 ||
      degree_u < 1 || degree_v < 1 || nu > 100000 || nv > 100000 || nu * nv > 4000000) {
    return kInvalidArgument;
  }
  return surface_guard(context, [&](RecipeReplay& replay) {
    if (replay.wires.size() < count) return kInvalidArgument;
    NCollection_Array2<gp_Pnt> pts(1, static_cast<int>(nu), 1, static_cast<int>(nv));
    NCollection_Array2<double> ws(1, static_cast<int>(nu), 1, static_cast<int>(nv));
    bool rational = false;
    for (std::size_t i = 0; i < nu; ++i) {
      for (std::size_t j = 0; j < nv; ++j) {
        const double* p = poles + (i * nv + j) * 4;
        if (!(std::isfinite(p[0]) && std::isfinite(p[1]) && std::isfinite(p[2]) && p[3] > 0.0)) {
          return kInvalidArgument;
        }
        pts.SetValue(static_cast<int>(i + 1), static_cast<int>(j + 1), gp_Pnt(p[0], p[1], p[2]));
        ws.SetValue(static_cast<int>(i + 1), static_cast<int>(j + 1), p[3]);
        rational = rational || p[3] != 1.0;
      }
    }
    NCollection_Array1<double>* uk = nullptr;
    NCollection_Array1<int>* um = nullptr;
    NCollection_Array1<double>* vk = nullptr;
    NCollection_Array1<int>* vm = nullptr;
    loft_flat_to_knots(flat_u, n_flat_u, uk, um);
    const std::unique_ptr<NCollection_Array1<double>> uk_own(uk);
    const std::unique_ptr<NCollection_Array1<int>> um_own(um);
    loft_flat_to_knots(flat_v, n_flat_v, vk, vm);
    const std::unique_ptr<NCollection_Array1<double>> vk_own(vk);
    const std::unique_ptr<NCollection_Array1<int>> vm_own(vm);
    if (n_flat_u != nu + degree_u + 1 || n_flat_v != nv + degree_v + 1) return kInvalidArgument;
    Handle(Geom_BSplineSurface) surface =
        rational ? new Geom_BSplineSurface(pts, ws, *uk, *vk, *um, *vm, static_cast<int>(degree_u),
                                           static_cast<int>(degree_v), false, false)
                 : new Geom_BSplineSurface(pts, *uk, *vk, *um, *vm, static_cast<int>(degree_u),
                                           static_cast<int>(degree_v), false, false);
    BRepBuilderAPI_MakeFace make(surface, 1e-7);
    if (!make.IsDone()) throw SurfaceKernelFailure{};
    TopoDS_Shape out = make.Face();
    if (cap != 0U) {
      ShapeAnalysis_FreeBounds bounds(out);
      const bool open = TopExp_Explorer(bounds.GetClosedWires(), TopAbs_WIRE).More() ||
                        TopExp_Explorer(bounds.GetOpenWires(), TopAbs_WIRE).More();
      out = open ? cap_exact_candidate(out, 1e-6) : loft_solid_from_closed(out);
    }
    if (!replay_valid(out)) throw SurfaceRefusal{};
    if (cap != 0U && (!replay_airtight(out) || replay_volume(out) <= 0.0)) throw SurfaceRefusal{};
    replay.wires.resize(replay.wires.size() - count);
    replay.stack.push_back(out);
    return kOk;
  });
}

// Straight: BRepOffsetAPI_ThruSections(ruled) through the popped wires (exact ruled faces;
// coaxial circles give OCCT's own cylinder/cone). close repeats the first section at the end;
// a non-null start/end point adds an apex vertex; cap asks ThruSections for a solid.
extern "C" std::int32_t narwhal_occt_adapter_replay_loft_ruled(
    void* const context, const std::size_t count, const std::uint32_t close,
    const std::uint32_t cap, const double* const start, const double* const end) noexcept {
  return surface_guard(context, [&](RecipeReplay& replay) {
    if (count == 0 || replay.wires.size() < count) return kInvalidArgument;
    BRepOffsetAPI_ThruSections maker(cap != 0U, /*ruled=*/true, 1e-6);
    maker.CheckCompatibility(false);
    const std::size_t first = replay.wires.size() - count;
    if (start != nullptr) maker.AddVertex(BRepBuilderAPI_MakeVertex(gp_Pnt(start[0], start[1], start[2])).Vertex());
    for (std::size_t i = first; i < replay.wires.size(); ++i) maker.AddWire(replay.wires[i]);
    if (close != 0U) maker.AddWire(replay.wires[first]);
    if (end != nullptr) maker.AddVertex(BRepBuilderAPI_MakeVertex(gp_Pnt(end[0], end[1], end[2])).Vertex());
    maker.Build();
    if (!maker.IsDone()) throw SurfaceKernelFailure{};
    TopoDS_Shape out = maker.Shape();
    if (cap != 0U) {
      if (replay_count(out, TopAbs_SOLID) != 1) throw SurfaceRefusal{};
      if (replay_volume(out) < 0.0) out = out.Reversed();
      if (!replay_airtight(out)) throw SurfaceRefusal{};
    }
    if (!replay_valid(out)) throw SurfaceRefusal{};
    replay.wires.resize(first);
    replay.stack.push_back(out);
    return kOk;
  });
}
