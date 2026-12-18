// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: DeleteFace on an exact OCCT master. The kept faces are the source's own faces
// (same TShape: surfaces, pcurves, edges and tolerances untouched), sewn into nothing new:
// they go into one shell as they are. No healing, no refit, never a tessellation. A result
// the checker rejects is refused, never repaired.
namespace {
struct DeleteFacesRefusal {};
TopoDS_Shape delete_faces_candidate(const TopoDS_Shape& source, const std::uint32_t* picked,
                                    std::size_t count) {
  if (source.ShapeType() != TopAbs_SHELL && source.ShapeType() != TopAbs_SOLID &&
      source.ShapeType() != TopAbs_COMPOUND)
    throw DeleteFacesRefusal{};
  exact_shape_budget(source);
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(source, TopAbs_FACE, faces);
  std::vector<bool> drop(static_cast<std::size_t>(faces.Extent()), false);
  for (std::size_t i = 0; i < count; ++i) {
    const std::uint32_t k = picked[i];
    if (k >= drop.size() || drop[k]) throw DeleteFacesRefusal{};  // out of range or repeated
    drop[k] = true;
  }
  if (count == 0 || count >= drop.size()) throw DeleteFacesRefusal{};  // nothing left / no-op
  BRep_Builder builder;
  TopoDS_Shell shell;
  builder.MakeShell(shell);
  for (TopExp_Explorer ex(source, TopAbs_FACE); ex.More(); ex.Next()) {
    const int index = faces.FindIndex(ex.Current());
    if (!drop[static_cast<std::size_t>(index - 1)]) builder.Add(shell, ex.Current());
  }
  shell.Closed(BRep_Tool::IsClosed(shell));
  if (!BRepCheck_Analyzer(shell, true).IsValid()) throw DeleteFacesRefusal{};
  return shell;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_delete_faces(
    const std::uint8_t* input, std::size_t length, const std::uint32_t* picked, std::size_t count,
    std::uint32_t format, std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || picked == nullptr || required == nullptr ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const TopoDS_Shape shell = delete_faces_candidate(deserialize_shape(input, length), picked, count);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shell, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const DeleteFacesRefusal&) { return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
