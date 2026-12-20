// SPDX-License-Identifier: MIT
// Boolean result cleanup ported from MitCad (https://github.com/mitcad/Mitcad, commit
// 946268f51f7b6e47a353f7806323ef9e3675457b), geometry/src/boolean.cpp: remove_internal_edges (mitcad#1371) and
// single_curve_seams (mitcad#3982, #4417, #4024). MIT licence, Copyright (c) 2026 MitCad
// contributors; see THIRD_PARTY_NOTICES. Changes: the trace and SeamReport dropped, and
// sub-shapes the result shares with an operand are never changed (an OCCT boolean shares
// unmodified sub-shapes with its operands, which another recipe may still hold).
//
// MEASURED (OCCT 8.0.1, recipe test boolean_cleanup_*): a cylinder cut flat along its seam
// line down to a step keeps a piece of the seam line that bounds the side once but carries
// both seam p-curves; a fillet of the top/cut edge ending there came out INVALID at r = 0.3,
// 0.5 and 1 (valid with the cylinder's seam turned 90 degrees away). A box fused with a
// prism whose ridge lies on the box's top face keeps that ridge as an INTERNAL edge of the
// merged top face, through UnifySameDomain.
#include <BRepAdaptor_Curve.hxx>
#include <BRepTools.hxx>
#include <BRep_Builder.hxx>
#include <Geom2d_Curve.hxx>
#include <NCollection_DataMap.hxx>
#include <NCollection_IndexedDataMap.hxx>
#include <NCollection_List.hxx>
#include <NCollection_Map.hxx>
#include <Precision.hxx>
#include <Standard_ErrorHandler.hxx>
#include <TopExp.hxx>
#include <TopExp_Explorer.hxx>
#include <TopTools_ShapeMapHasher.hxx>
#include <gp.hxx>
#include <optional>
#include <utility>
#include <vector>

namespace {
namespace boolean_cleanup {

using Kept = NCollection_Map<TopoDS_Shape, TopTools_ShapeMapHasher>;

// Narwhal: `kept` holds the operands' faces and edges, which the result may share; they are
// never changed.
int remove_internal_edges(const TopoDS_Shape& result, const Kept& kept) {
  NCollection_Map<TopoDS_Shape, TopTools_ShapeMapHasher> bounding;
  std::vector<TopoDS_Shape>                              faces;
  NCollection_Map<TopoDS_Shape, TopTools_ShapeMapHasher> seen;
  for (TopExp_Explorer f(result, TopAbs_FACE); f.More(); f.Next()) {
    bool internal = false;
    for (TopExp_Explorer e(f.Current(), TopAbs_EDGE); e.More(); e.Next()) {
      if (e.Current().Orientation() == TopAbs_INTERNAL) {
        internal = true;
      } else if (e.Current().Orientation() != TopAbs_EXTERNAL) {
        bounding.Add(e.Current());
      }
    }
    if (internal && seen.Add(f.Current())) {
      faces.push_back(f.Current());
    }
  }
  int count = 0;
  for (TopoDS_Shape& face : faces) {
    bool bounds = false;
    for (TopExp_Explorer e(face, TopAbs_EDGE); e.More() && !bounds; e.Next()) {
      bounds = e.Current().Orientation() == TopAbs_INTERNAL && bounding.Contains(e.Current());
    }
    if (!bounds && !kept.Contains(face)) {
      BRepTools::RemoveInternals(face);
      ++count;
    }
  }
  return count;
}

constexpr double kSameCurve = 1.0e-7;
struct EdgePoints {
  gp_Pnt first;
  gp_Pnt middle;
  gp_Pnt last;
};

EdgePoints points_of(const TopoDS_Edge& edge) {
  const BRepAdaptor_Curve curve(edge);
  const double first = curve.FirstParameter();
  const double last = curve.LastParameter();
  return {curve.Value(first), curve.Value(0.5 * (first + last)), curve.Value(last)};
}

// Whether `face` has an edge other than `edge` at the same place as it.
bool edge_alongside(const TopoDS_Edge& edge, const TopoDS_Face& face) {
  EdgePoints here;
  try {
    OCC_CATCH_SIGNALS
    here = points_of(edge);
  } catch (const Standard_Failure&) {
    return true;
  }
  for (TopExp_Explorer e(face, TopAbs_EDGE); e.More(); e.Next()) {
    const TopoDS_Edge other = TopoDS::Edge(e.Current());
    if (other.IsSame(edge) || BRep_Tool::Degenerated(other)) {
      continue;
    }
    const double within = BRep_Tool::Tolerance(edge) + BRep_Tool::Tolerance(other) + Precision::Confusion();
    EdgePoints there;
    try {
      OCC_CATCH_SIGNALS
      there = points_of(other);
    } catch (const Standard_Failure&) {
      continue;
    }
    const bool ends = (here.first.Distance(there.first) <= within && here.last.Distance(there.last) <= within) ||
                      (here.first.Distance(there.last) <= within && here.last.Distance(there.first) <= within);
    if (ends && here.middle.Distance(there.middle) <= within) {
      return true;
    }
  }
  return false;
}

// The unit normal of `face`'s surface at the middle of `edge` (its curve on
// the face as `edge` is oriented), and the point there; none where the
// edge has no curve on the face or the surface no normal there.
std::optional<std::pair<gp_Dir, gp_Pnt>> normal_at_middle(const TopoDS_Edge& edge, const TopoDS_Face& face) {
  try {
    OCC_CATCH_SIGNALS
    double first = 0.0, last = 0.0;
    const occ::handle<Geom2d_Curve> curve = BRep_Tool::CurveOnSurface(edge, face, first, last);
    if (curve.IsNull()) {
      return std::nullopt;
    }
    const gp_Pnt2d uv = curve->Value(0.5 * (first + last));
    const BRepAdaptor_Surface surface(face, false);
    gp_Pnt point;
    gp_Vec du, dv;
    surface.D1(uv.X(), uv.Y(), point, du, dv);
    const gp_Vec normal = du.Crossed(dv);
    if (normal.Magnitude() <= gp::Resolution()) {
      return std::nullopt;
    }
    return std::make_pair(gp_Dir(normal), point);
  } catch (const Standard_Failure&) {
    return std::nullopt;
  }
}

// The angle in degrees (0 to 90) between the surfaces of `face` and of the
// other faces that use `edge` at its middle, the largest one; none where it
// cannot be measured.
std::optional<double> angle_along(const TopoDS_Edge& edge, const TopoDS_Face& face,
                                  const NCollection_List<TopoDS_Shape>& faces) {
  const auto here = normal_at_middle(edge, face);
  if (!here) {
    return std::nullopt;
  }
  std::optional<double> largest;
  for (const TopoDS_Shape& other : faces) {
    if (other.IsSame(face)) {
      continue;
    }
    const auto there = normal_at_middle(edge, TopoDS::Face(other.Oriented(TopAbs_FORWARD)));
    if (!there) {
      return std::nullopt;
    }
    const double sine = std::min(1.0, gp_Vec(here->first).Crossed(gp_Vec(there->first)).Magnitude());
    const double degrees = std::asin(sine) * 57.29577951308232;
    largest = largest ? std::max(*largest, degrees) : degrees;
  }
  return largest;
}

int single_curve_seams(const TopoDS_Shape& result, const Kept& kept) {
  int count = 0;
  BRep_Builder builder;
  NCollection_IndexedDataMap<TopoDS_Shape, NCollection_List<TopoDS_Shape>, TopTools_ShapeMapHasher> faces_of;
  TopExp::MapShapesAndAncestors(result, TopAbs_EDGE, TopAbs_FACE, faces_of);
  // Whether a face other than `face` on its surface uses `edge`.
  const auto shared_on_surface = [&](const TopoDS_Edge& edge, const TopoDS_Face& face) {
    const int index = faces_of.FindIndex(edge);
    if (index == 0) {
      return false;
    }
    TopLoc_Location location;
    const occ::handle<Geom_Surface>& surface = BRep_Tool::Surface(face, location);
    for (const TopoDS_Shape& other : faces_of(index)) {
      if (other.IsSame(face)) {
        continue;
      }
      TopLoc_Location other_location;
      const occ::handle<Geom_Surface>& other_surface = BRep_Tool::Surface(TopoDS::Face(other), other_location);
      if (other_surface == surface && other_location.IsEqual(location)) {
        return true;
      }
    }
    return false;
  };
  NCollection_Map<TopoDS_Shape, TopTools_ShapeMapHasher> faces;
  for (TopExp_Explorer f(result, TopAbs_FACE); f.More(); f.Next()) {
    if (!faces.Add(f.Current())) {
      continue;
    }
    const TopoDS_Face face = TopoDS::Face(f.Current().Oriented(TopAbs_FORWARD));
    // How often the face uses each edge, and the use of each one used once.
    NCollection_DataMap<TopoDS_Shape, int, TopTools_ShapeMapHasher> uses;
    NCollection_DataMap<TopoDS_Shape, TopoDS_Shape, TopTools_ShapeMapHasher> used_as;
    for (TopExp_Explorer e(face, TopAbs_EDGE); e.More(); e.Next()) {
      int* seen = uses.ChangeSeek(e.Current());
      if (seen != nullptr) {
        ++*seen;
      } else {
        uses.Bind(e.Current(), 1);
        used_as.Bind(e.Current(), e.Current());
      }
    }
    NCollection_Map<TopoDS_Shape, TopTools_ShapeMapHasher> edges;
    for (TopExp_Explorer e(face, TopAbs_EDGE); e.More(); e.Next()) {
      const TopoDS_Edge edge = TopoDS::Edge(e.Current().Oriented(TopAbs_FORWARD));
      if (!edges.Add(edge) || kept.Contains(edge) || BRep_Tool::Degenerated(edge) ||
          !BRep_Tool::IsClosed(edge, face)) {
        continue;
      }
      // Whether the edge's two curves on the face lie on each other (a seam
      // of no width, mitcad#3982).
      double first = 0.0, last = 0.0, other_first = 0.0, other_last = 0.0;
      const occ::handle<Geom2d_Curve> one = BRep_Tool::CurveOnSurface(edge, face, first, last);
      const occ::handle<Geom2d_Curve> other =
          BRep_Tool::CurveOnSurface(TopoDS::Edge(edge.Reversed()), face, other_first, other_last);
      bool no_width = !one.IsNull() && !other.IsNull();
      for (const double t : {0.0, 0.5, 1.0}) {
        if (!no_width) {
          break;
        }
        const double at = first + t * (last - first);
        no_width = one->Value(at).Distance(other->Value(at)) <= kSameCurve;
      }
      const TopoDS_Shape& use = used_as.Find(e.Current());
      if (uses.Find(e.Current()) == 1 &&
          (use.Orientation() == TopAbs_FORWARD || use.Orientation() == TopAbs_REVERSED) &&
          !shared_on_surface(edge, face) && !edge_alongside(edge, face)) {
        const int index = faces_of.FindIndex(edge);
        const std::optional<double> angle =
            index > 0 ? angle_along(TopoDS::Edge(use), face, faces_of(index)) : std::optional<double>();
        const bool smooth = !angle || *angle < 1.0;
        if (smooth) {
          // (mitcad#4024) A tangent edge keeps two curves a period apart,
          // but a seam of no width still gets one curve, below.
          if (!no_width) {
            continue;
          }
        } else {
          double own_first = 0.0, own_last = 0.0;
          const occ::handle<Geom2d_Curve> own =
              BRep_Tool::CurveOnSurface(TopoDS::Edge(use), face, own_first, own_last);
          if (own.IsNull()) {
            continue;
          }
          builder.UpdateEdge(edge, occ::down_cast<Geom2d_Curve>(own->Copy()), face, BRep_Tool::Tolerance(edge));
          builder.Range(edge, face, own_first, own_last);
          ++count;
          continue;
        }
      }
      if (!no_width) {
        continue;
      }
      builder.UpdateEdge(edge, one, face, BRep_Tool::Tolerance(edge));
      builder.Range(edge, face, first, last);
      ++count;
    }
  }
  return count;
}

}  // namespace boolean_cleanup

// Cleans the boolean `result` of `a` and `b` in place, as MitCad does: internal edges that
// bound no face are removed (mitcad#1371) and seam edges a face uses once get the one p-curve
// of their use (mitcad#3982, #4417, #4024). Only topology and p-curves change: every face keeps
// its exact surface and every edge its 3D curve. A copy is NOT used: MEASURED,
// BRepBuilderAPI_Copy itself rebuilds the one-sided seam with one p-curve, so it cannot give a
// before/after. Sub-shapes the result shares with an operand are left untouched. Returns how
// many faces and edges changed.
int clean_boolean_result(const TopoDS_Shape& result, const TopoDS_Shape& a, const TopoDS_Shape& b) {
  boolean_cleanup::Kept kept;
  for (const TopoDS_Shape* operand : {&a, &b}) {
    for (TopExp_Explorer ex(*operand, TopAbs_FACE); ex.More(); ex.Next()) kept.Add(ex.Current());
    for (TopExp_Explorer ex(*operand, TopAbs_EDGE); ex.More(); ex.Next()) kept.Add(ex.Current());
  }
  return boolean_cleanup::remove_internal_edges(result, kept) +
         boolean_cleanup::single_curve_seams(result, kept);
}

}  // namespace
