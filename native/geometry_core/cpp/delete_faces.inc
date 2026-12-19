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

// Test support: face `index` (0-based MapShapes order) as exact numbers to compare bit for
// bit: surface type, orientation, UV bounds, and the plane or cylinder frame (plus radius).
// out[16]; returns 0, or kPolicyRefused for another surface type or index.
extern "C" std::int32_t narwhal_occt_adapter_face_fingerprint(const std::uint8_t* input,
                                                             std::size_t length,
                                                             std::uint32_t index,
                                                             double* out) noexcept {
  if (input == nullptr || length == 0 || out == nullptr) return kInvalidArgument;
  try {
    TopTools_IndexedMapOfShape faces;
    TopExp::MapShapes(deserialize_shape(input, length), TopAbs_FACE, faces);
    if (index >= static_cast<std::uint32_t>(faces.Extent())) return kPolicyRefused;
    const TopoDS_Face face = TopoDS::Face(faces(static_cast<int>(index) + 1));
    const BRepAdaptor_Surface surface(face, false);
    gp_Ax3 frame;
    double radius = 0.0;
    if (surface.GetType() == GeomAbs_Plane) {
      frame = surface.Plane().Position();
    } else if (surface.GetType() == GeomAbs_Cylinder) {
      frame = surface.Cylinder().Position();
      radius = surface.Cylinder().Radius();
    } else {
      return kPolicyRefused;
    }
    double u0, u1, v0, v1;
    BRepTools::UVBounds(face, u0, u1, v0, v1);
    const gp_Pnt& p = frame.Location();
    const gp_Dir& z = frame.Direction();
    const gp_Dir& x = frame.XDirection();
    const double values[16] = {static_cast<double>(surface.GetType()),
                               static_cast<double>(face.Orientation()),
                               u0, u1, v0, v1, p.X(), p.Y(), p.Z(), z.X(), z.Y(), z.Z(),
                               x.X(), x.Y(), x.Z(), radius};
    std::copy(values, values + 16, out);
    return 0;
  } catch (...) {
    return kMalformedBrep;
  }
}
