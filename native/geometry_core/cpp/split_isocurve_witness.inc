// Test-only witness for the Split Isocurve Shrink suite: the underlying surface's own
// parameter bounds, the face's trimmed UV bounds, and whether every boundary edge (a seam
// in BOTH orientations) still carries a pcurve on the face. Read from trusted B-rep bytes.
// out: su0, su1, sv0, sv1, tu0, tu1, tv0, tv1, edge uses, edge uses missing a pcurve.
extern "C" int narwhal_occt_adapter_face_domain_witness(const std::uint8_t* data,
                                                        std::size_t length,
                                                        std::uint32_t index,
                                                        double* out) noexcept {
  try {
    ShapeMap faces;
    map_shapes(deserialize_shape(data, length), TopAbs_FACE, faces);
    if (index < 1 || static_cast<int>(index) > faces.Extent()) return kInvalidArgument;
    const auto face = TopoDS::Face(faces.FindKey(static_cast<int>(index)));
    const auto surface = BRep_Tool::Surface(face);
    if (surface.IsNull()) return kInvalidArgument;
    double values[10] = {};
    surface->Bounds(values[0], values[1], values[2], values[3]);
    BRepTools::UVBounds(face, values[4], values[5], values[6], values[7]);
    const auto forward = TopoDS::Face(face.Oriented(TopAbs_FORWARD));
    const auto has_pcurve = [&forward](const TopoDS_Edge& edge) {
      double first = 0.0, last = 0.0;
      return !BRep_Tool::CurveOnSurface(edge, forward, first, last).IsNull();
    };
    for (TopExp_Explorer it(forward, TopAbs_EDGE); it.More(); it.Next()) {
      const auto edge = TopoDS::Edge(it.Current());
      if (BRep_Tool::IsClosed(edge, forward)) {
        for (const auto orientation : {TopAbs_FORWARD, TopAbs_REVERSED}) {
          values[8] += 1.0;
          if (!has_pcurve(TopoDS::Edge(edge.Oriented(orientation)))) values[9] += 1.0;
        }
      } else {
        values[8] += 1.0;
        if (!has_pcurve(edge)) values[9] += 1.0;
      }
    }
    std::copy(values, values + 10, out);
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}
