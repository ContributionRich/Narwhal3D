// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: CreateSolid. The closed solids that the surfaces and polysurfaces of `input` (one
// compound) bound, exactly through BOPAlgo_MakerVolume: every face of a result is a trimmed
// piece of an input face's own surface, never a mesh. A region that is not enclosed on every
// side is not a solid and is never made; when no region is enclosed the call is refused.
// Every returned solid is checked valid and closed (each edge shared by two faces).
#include <BOPAlgo_MakerVolume.hxx>
#include <BRepLib.hxx>
namespace {
struct MakeVolumeRefusal {};

TopoDS_Shape make_volume_solids(const TopoDS_Shape& input) {
  exact_shape_budget(input);
  TopTools_ListOfShape arguments;
  for (TopoDS_Iterator it(input); it.More(); it.Next()) arguments.Append(it.Value());
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(input, TopAbs_FACE, faces);
  if (arguments.IsEmpty() || faces.Extent() < 2) throw MakeVolumeRefusal{};
  BOPAlgo_MakerVolume maker;
  maker.SetArguments(arguments);
  maker.SetIntersect(true);
  maker.SetAvoidInternalShapes(true);
  maker.SetNonDestructive(true);
  maker.Perform();
  if (maker.HasErrors()) throw MakeVolumeRefusal{};
  BRep_Builder builder;
  TopoDS_Compound out;
  builder.MakeCompound(out);
  int count = 0;
  for (TopExp_Explorer ex(maker.Shape(), TopAbs_SOLID); ex.More(); ex.Next()) {
    TopoDS_Solid solid = TopoDS::Solid(ex.Current());
    TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
    TopExp::MapShapesAndAncestors(solid, TopAbs_EDGE, TopAbs_FACE, edge_faces);
    for (int e = 1; e <= edge_faces.Extent(); ++e) {
      if (BRep_Tool::Degenerated(TopoDS::Edge(edge_faces.FindKey(e)))) continue;
      if (edge_faces(e).Extent() != 2) throw MakeVolumeRefusal{};
    }
    BRepLib::OrientClosedSolid(solid);
    if (!BRepCheck_Analyzer(solid, true).IsValid()) throw MakeVolumeRefusal{};
    builder.Add(out, solid);
    ++count;
  }
  if (count == 0) throw MakeVolumeRefusal{};
  return out;
}
}  // namespace

// The enclosed solids of the compound `input`, as a compound of solids at `format`;
// kPolicyRefused when the inputs enclose no volume.
extern "C" std::int32_t narwhal_occt_adapter_make_volume(
    const std::uint8_t* input, std::size_t length, std::uint32_t format, std::uint8_t* output,
    std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || required == nullptr || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    if (shape.ShapeType() != TopAbs_COMPOUND) return kPolicyRefused;
    return write_shape(make_volume_solids(shape), format, output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const MakeVolumeRefusal&) { return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
