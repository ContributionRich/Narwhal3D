// Test oracle for the native exact-shape value codec (formerly the Python OCP
// `encode_legacy` path in spike/test_native_master_store.py). It reads, edits and writes a
// shape through OCCT directly -- translation built with gp_Trsf::SetTranslation, faces
// numbered by TopExp::MapShapes -- so `narwhal_occt_adapter_shape_value` and the exact face
// extractor are checked against an independent construction, not against themselves.
// mode: 0 as read, 1 Reverse, 2 Move(+dx), 3 Location(+dx), 4 face `face` alone.
extern "C" std::int32_t narwhal_occt_adapter_master_codec_oracle(
    const std::uint8_t* data, std::size_t length, std::uint32_t mode, std::uint32_t format,
    std::uint32_t triangles, double dx, std::uint32_t face, std::uint8_t* output,
    std::size_t capacity, std::size_t* required) noexcept {
  try {
    if (mode > 4 || format > BinTools_FormatVersion_CURRENT || triangles > 1)
      return kInvalidArgument;
    std::istringstream input(std::string(reinterpret_cast<const char*>(data), length),
                             std::ios::in | std::ios::binary);
    TopoDS_Shape shape;
    BinTools::Read(shape, input);
    if (shape.IsNull()) return kMalformedBrep;
    gp_Trsf translation;
    translation.SetTranslation(gp_Vec(dx, 0., 0.));
    if (mode == 1) shape.Reverse();
    if (mode == 2) shape.Move(TopLoc_Location(translation));
    if (mode == 3) shape.Location(TopLoc_Location(translation));
    if (mode == 4) {
      TopTools_IndexedMapOfShape faces;
      TopExp::MapShapes(shape, TopAbs_FACE, faces);
      if (face < 1 || static_cast<int>(face) > faces.Extent()) return kInvalidArgument;
      shape = faces.FindKey(static_cast<int>(face));
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    if (triangles == 1 && format == 0) {
      BinTools::Write(shape, stream);
    } else {
      BinTools::Write(shape, stream, triangles != 0, false,
                      format == 0 ? BinTools_FormatVersion_CURRENT
                                  : static_cast<BinTools_FormatVersion>(format));
    }
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
