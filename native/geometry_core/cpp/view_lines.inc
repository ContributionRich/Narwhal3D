// SPDX-License-Identifier: GPL-3.0-or-later
// Make2D (#1750): the lines a parallel view shows and hides, exactly.
//
// OCCT's hidden-line removal (HLRBRep_Algo) finds which parts of the edges and outlines are
// visible. Its flat curves are not used: a circle seen from its edge comes back as a chain of
// 15 points there. Each part is taken as the piece of its own 3-D curve instead, converted
// exactly to a B-spline, and its control points are projected.
#include <HLRBRep_TypeOfResultingEdge.hxx>

// `data`: a BinTools compound; `frame`: the view's normal (toward the eye), right and up,
// each xyz and orthonormal. Records as edge_curves writes them, the poles (u, v, 0) on the
// view's right and up axes. The index is 8 * child + kind + 1 with child and kind from 0:
// kind 0 sharp edges, 1 outlines that are lines, circles or ellipses, 2 other outlines, which
// OCCT fits, 3 tangent edges; 4 more for the hidden ones. A line seen from its end is left out
// by OCCT.
extern "C" std::int32_t narwhal_occt_adapter_view_lines(
    const std::uint8_t* data, std::size_t length, const double* frame, double* out,
    std::size_t capacity, std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || frame == nullptr || required == nullptr ||
      (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape packed;
  try {
    packed = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  if (packed.ShapeType() != TopAbs_COMPOUND) return kInvalidArgument;
  gp_Ax2 ax;
  try {
    ax = gp_Ax2(gp_Pnt(0, 0, 0), gp_Dir(frame[0], frame[1], frame[2]),
                gp_Dir(frame[3], frame[4], frame[5]));
  } catch (...) {
    return kInvalidArgument;
  }
  try {
    std::vector<TopoDS_Shape> shapes;
    for (TopoDS_Iterator it(packed); it.More(); it.Next()) shapes.push_back(it.Value());
    Handle(HLRBRep_Algo) algo = new HLRBRep_Algo();
    for (const TopoDS_Shape& shape : shapes) algo->Add(shape);
    algo->Projector(HLRAlgo_Projector(ax));
    algo->Update();
    algo->Hide();
    HLRBRep_HLRToShape hlr(algo);
    const gp_XYZ right(frame[3], frame[4], frame[5]), up(frame[6], frame[7], frame[8]);
    const std::pair<HLRBRep_TypeOfResultingEdge, int> kinds[] = {
        {HLRBRep_Sharp, 0}, {HLRBRep_OutLine, 1}, {HLRBRep_Rg1Line, 3}};
    std::vector<double> records;
    for (std::size_t i = 0; i < shapes.size(); ++i) {
      for (const bool visible : {true, false}) {
        for (const auto& [type, base] : kinds) {
          const TopoDS_Shape comp = hlr.CompoundOfEdges(shapes[i], type, visible, true);
          if (comp.IsNull()) continue;
          for (TopExp_Explorer it(comp, TopAbs_EDGE); it.More(); it.Next()) {
            const TopoDS_Edge edge = TopoDS::Edge(it.Current());
            double first = 0, last = 0;
            const Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, first, last);
            if (curve.IsNull()) return kKernelFailure;
            if (last - first <= Precision::PConfusion()) continue;
            int kind = base;
            if (type == HLRBRep_OutLine) {
              const GeomAbs_CurveType t = GeomAdaptor_Curve(curve).GetType();
              if (t != GeomAbs_Line && t != GeomAbs_Circle && t != GeomAbs_Ellipse) kind = 2;
            }
            const Handle(Geom_BSplineCurve) bs =
                GeomConvert::CurveToBSplineCurve(new Geom_TrimmedCurve(curve, first, last));
            if (bs->IsPeriodic()) bs->SetNotPeriodic();
            const int n = bs->NbPoles();
            std::vector<double> knots;
            for (int k = 1; k <= bs->NbKnots(); ++k) {
              for (int m = 0; m < bs->Multiplicity(k); ++m) knots.push_back(bs->Knot(k));
            }
            knots.erase(knots.begin());
            knots.pop_back();
            records.insert(records.end(),
                           {static_cast<double>(8 * i + kind + (visible ? 0 : 4) + 1),
                            static_cast<double>(bs->Degree()), static_cast<double>(n),
                            static_cast<double>(knots.size())});
            for (int p = 1; p <= n; ++p) {
              const gp_XYZ q = bs->Pole(p).XYZ();
              records.insert(records.end(), {q.Dot(right), q.Dot(up), 0.0});
            }
            for (int p = 1; p <= n; ++p) records.push_back(bs->Weight(p));
            records.insert(records.end(), knots.begin(), knots.end());
          }
        }
      }
    }
    *required = records.size();
    if (capacity < records.size()) return kBufferTooSmall;
    if (!records.empty()) std::memcpy(out, records.data(), records.size() * sizeof(double));
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}
