// Test oracle for the meshed-master transform hazard (formerly the Python OCP half of
// spike/test_meshed_master_transform.py). An older display mesher triangulated a master IN
// PLACE; BRepBuilderAPI_GTransform of such a master leaves edge polygons that no longer lie
// on the transformed triangulation, so the result is invalid. Production must clean the
// copy it transforms. This oracle meshes a shape in place, writes it WITH triangles (the
// input a production transform must survive) and measures the raw, pre-fix call.
#include <BRepBuilderAPI_GTransform.hxx>
#include <BRepCheck_Analyzer.hxx>
#include <BRepCheck_Edge.hxx>
#include <BRepCheck_ListOfStatus.hxx>
#include <BRepMesh_IncrementalMesh.hxx>
#include <gp_GTrsf.hxx>

namespace {
TopoDS_Shape meshed_oracle_gtransform(const TopoDS_Shape& shape, const double* m) {
  gp_GTrsf g;
  g.SetVectorialPart(gp_Mat(m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]));
  g.SetTranslationPart(gp_XYZ(m[3], m[7], m[11]));
  return BRepBuilderAPI_GTransform(shape, g, true).Shape();
}
}  // namespace

// facts (6 doubles): [0] every face of the meshed input has a triangulation, [1] raw
// GTransform of it is valid, [2] some edge of that result reports
// BRepCheck_InvalidPolygonOnTriangulation, [3] its solid count, [4] raw GTransform of a
// mesh-keeping copy is valid, [5] raw GTransform of a mesh-free copy is valid.
// output: the meshed input as BinTools WITH triangles.
extern "C" std::int32_t narwhal_occt_adapter_meshed_master_oracle(
    const std::uint8_t* data, std::size_t length, const double* matrix, double deflection,
    double angle, double* facts, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  try {
    TopoDS_Shape shape = deserialize_shape(data, length);
    BRepMesh_IncrementalMesh(shape, deflection, false, angle, true);
    bool meshed = true;
    for (TopExp_Explorer it(shape, TopAbs_FACE); it.More(); it.Next()) {
      TopLoc_Location loc;
      meshed = meshed && !BRep_Tool::Triangulation(TopoDS::Face(it.Current()), loc).IsNull();
    }
    facts[0] = meshed ? 1. : 0.;
    const TopoDS_Shape raw = meshed_oracle_gtransform(shape, matrix);
    facts[1] = BRepCheck_Analyzer(raw).IsValid() ? 1. : 0.;
    bool polygon = false;
    for (TopExp_Explorer it(raw, TopAbs_EDGE); it.More(); it.Next()) {
      const TopoDS_Edge edge = TopoDS::Edge(it.Current());
      BRepCheck_Edge check(edge);
      polygon = polygon || check.CheckPolygonOnTriangulation(edge) ==
                               BRepCheck_InvalidPolygonOnTriangulation;
    }
    facts[2] = polygon ? 1. : 0.;
    int solids = 0;
    for (TopExp_Explorer it(raw, TopAbs_SOLID); it.More(); it.Next()) ++solids;
    facts[3] = solids;
    facts[4] = BRepCheck_Analyzer(meshed_oracle_gtransform(
                   BRepBuilderAPI_Copy(shape, true, true).Shape(), matrix)).IsValid() ? 1. : 0.;
    facts[5] = BRepCheck_Analyzer(meshed_oracle_gtransform(
                   BRepBuilderAPI_Copy(shape, true, false).Shape(), matrix)).IsValid() ? 1. : 0.;
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, true, false, BinTools_FormatVersion_CURRENT);
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
