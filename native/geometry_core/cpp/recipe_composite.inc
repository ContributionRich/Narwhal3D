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
