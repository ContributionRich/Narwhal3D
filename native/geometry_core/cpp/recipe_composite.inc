// Native recipe replay: stack plumbing for kinds composed from existing native operations
// (exact Cap, exact Join verification, Sweep1 parallel/Freeform) and the tapered extrusion.
// Included after recipe_profiles.inc.

#include <BRepBuilderAPI_TransitionMode.hxx>
#include <BRepOffsetAPI_MakeDraft.hxx>

// Serialize the top shape without popping it (cached two-pass by the caller's buffer).
extern "C" std::int32_t narwhal_occt_adapter_replay_top_bytes(
    void* const context, std::uint8_t* const output, const std::size_t capacity,
    std::size_t* const required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr)) return kInvalidArgument;
  *required = 0;
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.stack.empty()) return kInvalidArgument;
    replay.serialized = serialize_shape(replay.stack.back());
    const std::int32_t status = copy_serialized(replay.serialized, output, capacity, required);
    replay.serialized.clear();
    return status;
  });
}

extern "C" std::int32_t narwhal_occt_adapter_replay_pop(void* const context,
                                                        const std::size_t count) noexcept {
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.stack.size() < count) return kInvalidArgument;
    replay.stack.resize(replay.stack.size() - count);
    return kOk;
  });
}

// occt_backend.join_pack / freeform_inputs_bytes: a compound of the last `count` shapes
// (source 0) or wires (source 1), in order, pushed as one shape.
extern "C" std::int32_t narwhal_occt_adapter_replay_pack(void* const context,
                                                         const std::size_t count,
                                                         const std::uint32_t source) noexcept {
  if (count == 0 || source > 1) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    TopoDS_Compound compound;
    BRep_Builder builder;
    builder.MakeCompound(compound);
    if (source == 0) {
      if (replay.stack.size() < count) return kInvalidArgument;
      const std::size_t first = replay.stack.size() - count;
      for (std::size_t i = first; i < replay.stack.size(); ++i) builder.Add(compound, replay.stack[i]);
      replay.stack.resize(first);
    } else {
      if (replay.wires.size() < count) return kInvalidArgument;
      const std::size_t first = replay.wires.size() - count;
      for (std::size_t i = first; i < replay.wires.size(); ++i) builder.Add(compound, replay.wires[i]);
      replay.wires.resize(first);
    }
    replay.stack.push_back(compound);
    return kOk;
  });
}

// shape_from_bytes(..., wrapper_type): the TopoDS cast must succeed (OCCT type check).
// expected: TopAbs_ShapeEnum value (0 COMPOUND .. 7 VERTEX), or 8 for TopoDS_Shape.
extern "C" std::int32_t narwhal_occt_adapter_replay_expect_type(
    void* const context, const std::uint32_t expected) noexcept {
  if (expected > 8) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.stack.empty()) return kInvalidArgument;
    if (expected == 8) return kOk;
    return static_cast<std::uint32_t>(replay.stack.back().ShapeType()) == expected ? kOk
                                                                                  : kMalformedBrep;
  });
}

// Tapered extrusion (was the retired Python make_extrusion_ex) with a draft: BRepOffsetAPI_MakeDraft of the profile wire, pushed as
// the open shell; Rust caps it (supervised) when the profile is closed and solid.
// v = direction unit(3), angle (radians), slant length; sharp: 1 RightCorner, 0 RoundCorner.
// Pushes the shell and reports whether a planar face could be made (cap needed).
extern "C" std::int32_t narwhal_occt_adapter_replay_draft(
    void* const context, const double* const v, const std::uint32_t sharp,
    const std::uint32_t inward, const std::uint32_t solid, std::uint32_t* const needs_cap) noexcept {
  if (v == nullptr || needs_cap == nullptr || sharp > 1 || inward > 1 || solid > 1) {
    return kInvalidArgument;
  }
  *needs_cap = 0;
  return replay_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire wire = pop_wire(replay);
    bool face = false;
    if (wire.Closed() && solid == 1) {
      try {
        BRepBuilderAPI_MakeFace make(wire, true);
        face = make.IsDone();
      } catch (...) {
        face = false;
      }
    }
    BRepOffsetAPI_MakeDraft draft(wire, gp_Dir(v[0], v[1], v[2]), v[3]);
    draft.SetOptions(sharp == 1 ? BRepBuilderAPI_RightCorner : BRepBuilderAPI_RoundCorner);
    draft.SetDraft(inward == 1);
    draft.Perform(v[4]);
    if (!draft.IsDone()) return kKernelFailure;
    replay.stack.push_back(draft.Shape());
    *needs_cap = face ? 1 : 0;
    return kOk;
  });
}

// OURS: Tapered extrusion with Corners=Smooth (G2 degree-5 Bezier corner blends).
// `corner_poles` carries `corner_count` corners, each 36 doubles: 6 base poles (18 doubles)
// followed by 6 top poles (18 doubles). Builds degree-(5, 1) BSpline corner faces and planar
// tapered side faces, plus planar base/top caps when `solid == 1`, sewn into an airtight solid.
extern "C" std::int32_t narwhal_occt_adapter_replay_draft_smooth(
    void* const context, const double* const corner_poles, const std::size_t corner_count,
    const std::uint32_t solid) noexcept {
  if (corner_poles == nullptr || corner_count < 3 || solid > 1) {
    return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    auto pt = [&](const std::size_t corner, const std::size_t slot) -> gp_Pnt {
      const double* const p = corner_poles + (corner * 36 + slot * 3);
      return gp_Pnt(p[0], p[1], p[2]);
    };

    TColStd_Array1OfReal knots_u(1, 2);
    knots_u.SetValue(1, 0.0);
    knots_u.SetValue(2, 1.0);
    TColStd_Array1OfInteger mults_u(1, 2);
    mults_u.SetValue(1, 6);
    mults_u.SetValue(2, 6);
    TColStd_Array1OfReal knots_v(1, 2);
    knots_v.SetValue(1, 0.0);
    knots_v.SetValue(2, 1.0);
    TColStd_Array1OfInteger mults_v(1, 2);
    mults_v.SetValue(1, 2);
    mults_v.SetValue(2, 2);

    BRepBuilderAPI_Sewing sew(1e-6);
    BRepBuilderAPI_MakeWire base_wire;
    BRepBuilderAPI_MakeWire top_wire;

    for (std::size_t i = 0; i < corner_count; ++i) {
      const std::size_t next = (i + 1) % corner_count;

      TColgp_Array2OfPnt surf_poles(1, 6, 1, 2);
      TColgp_Array1OfPnt base_curve_poles(1, 6);
      TColgp_Array1OfPnt top_curve_poles(1, 6);
      for (int k = 0; k < 6; ++k) {
        const gp_Pnt bp = pt(i, static_cast<std::size_t>(k));
        const gp_Pnt tp = pt(i, static_cast<std::size_t>(6 + k));
        surf_poles.SetValue(k + 1, 1, bp);
        surf_poles.SetValue(k + 1, 2, tp);
        base_curve_poles.SetValue(k + 1, bp);
        top_curve_poles.SetValue(k + 1, tp);
      }

      const Handle(Geom_BSplineSurface) blend_surf =
          new Geom_BSplineSurface(surf_poles, knots_u, knots_v, mults_u, mults_v, 5, 1);
      BRepBuilderAPI_MakeFace make_blend(blend_surf, 1e-6);
      if (!make_blend.IsDone()) return kKernelFailure;
      sew.Add(make_blend.Face());

      const Handle(Geom_BSplineCurve) base_blend_crv =
          new Geom_BSplineCurve(base_curve_poles, knots_u, mults_u, 5);
      const Handle(Geom_BSplineCurve) top_blend_crv =
          new Geom_BSplineCurve(top_curve_poles, knots_u, mults_u, 5);
      BRepBuilderAPI_MakeEdge base_blend_edge(base_blend_crv);
      BRepBuilderAPI_MakeEdge top_blend_edge(top_blend_crv);
      if (!base_blend_edge.IsDone() || !top_blend_edge.IsDone()) return kKernelFailure;
      base_wire.Add(base_blend_edge.Edge());
      top_wire.Add(top_blend_edge.Edge());

      const gp_Pnt b0 = pt(i, 5);
      const gp_Pnt b1 = pt(next, 0);
      const gp_Pnt t1 = pt(next, 6);
      const gp_Pnt t0 = pt(i, 11);
      BRepBuilderAPI_MakeEdge e_bot(b0, b1);
      BRepBuilderAPI_MakeEdge e_right(b1, t1);
      BRepBuilderAPI_MakeEdge e_top(t1, t0);
      BRepBuilderAPI_MakeEdge e_left(t0, b0);
      if (!e_bot.IsDone() || !e_right.IsDone() || !e_top.IsDone() || !e_left.IsDone()) {
        return kKernelFailure;
      }
      BRepBuilderAPI_MakeWire side_wire(e_bot.Edge(), e_right.Edge(), e_top.Edge(), e_left.Edge());
      if (!side_wire.IsDone()) return kKernelFailure;
      BRepBuilderAPI_MakeFace make_side(side_wire.Wire(), true);
      if (!make_side.IsDone()) return kKernelFailure;
      sew.Add(make_side.Face());

      BRepBuilderAPI_MakeEdge base_line_edge(b0, b1);
      BRepBuilderAPI_MakeEdge top_line_edge(t0, t1);
      if (!base_line_edge.IsDone() || !top_line_edge.IsDone()) return kKernelFailure;
      base_wire.Add(base_line_edge.Edge());
      top_wire.Add(top_line_edge.Edge());
    }

    if (solid == 1) {
      if (!base_wire.IsDone() || !top_wire.IsDone()) return kKernelFailure;
      BRepBuilderAPI_MakeFace make_base(base_wire.Wire(), true);
      BRepBuilderAPI_MakeFace make_top(top_wire.Wire(), true);
      if (!make_base.IsDone() || !make_top.IsDone()) return kKernelFailure;
      sew.Add(make_base.Face());
      sew.Add(make_top.Face());
    }

    sew.Perform();
    TopoDS_Shape result = sew.SewedShape();
    if (solid == 1) {
      if (result.ShapeType() != TopAbs_SHELL || sew.NbFreeEdges() != 0) {
        return kKernelFailure;
      }
      BRepBuilderAPI_MakeSolid make_solid(TopoDS::Shell(result));
      if (!make_solid.IsDone()) return kKernelFailure;
      ShapeFix_Solid fixer(make_solid.Solid());
      fixer.Perform();
      result = fixer.Solid();
      if (!BRepCheck_Analyzer(result).IsValid()) return kKernelFailure;
    }
    replay.stack.push_back(result);
    return kOk;
  });
}
