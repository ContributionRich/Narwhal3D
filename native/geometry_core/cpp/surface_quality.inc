// Test-only exact measurement probes (the movability matrices of bugs #108-#110). They read
// caller-owned BinTools bytes and never build or alter geometry.

// Per unique BSpline face, in map order, 8 values: U degree, V degree, smallest/largest
// |Su x Sv| over the `grid` x `grid` cell centres of its UV bounds that classify IN
// (BRepClass_FaceClassifier at the face tolerance; 1.0 when none), the worst angle in degrees
// between neighbouring sample normals, lowest and highest sample Z, the IN sample count and
// the face area (BRepGProp::SurfaceProperties). *required = 8 * BSpline face count.
extern "C" std::int32_t narwhal_occt_adapter_bspline_face_quality(
    const std::uint8_t* data, std::size_t length, std::uint32_t grid, double* out,
    std::size_t capacity, std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || required == nullptr || grid == 0 || grid > 1000 ||
      (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap faces;
    map_shapes(shape, TopAbs_FACE, faces);
    std::vector<double> rows;
    const int n = static_cast<int>(grid);
    for (int f = 1; f <= faces.Extent(); ++f) {
      const TopoDS_Face face = TopoDS::Face(faces.FindKey(f));
      const BRepAdaptor_Surface adaptor(face, true);
      if (adaptor.GetType() != GeomAbs_BSplineSurface) continue;
      const Handle(Geom_BSplineSurface) bspline = adaptor.BSpline();
      const double u0 = adaptor.FirstUParameter(), u1 = adaptor.LastUParameter();
      const double v0 = adaptor.FirstVParameter(), v1 = adaptor.LastVParameter();
      const double tolerance = BRep_Tool::Tolerance(face);
      std::vector<double> jacobians;
      std::vector<std::optional<gp_Dir>> normals(static_cast<std::size_t>(n * n));
      double low = std::numeric_limits<double>::infinity();
      double high = -low;
      for (int i = 0; i < n; ++i) {
        for (int j = 0; j < n; ++j) {
          const double u = u0 + (u1 - u0) * (i + 0.5) / n;
          const double v = v0 + (v1 - v0) * (j + 0.5) / n;
          BRepClass_FaceClassifier classifier(face, gp_Pnt2d(u, v), tolerance);
          if (classifier.State() != TopAbs_IN) continue;
          gp_Pnt p;
          gp_Vec du, dv;
          adaptor.D1(u, v, p, du, dv);
          const gp_Vec cross = du.Crossed(dv);
          jacobians.push_back(cross.Magnitude());
          low = std::min(low, p.Z());
          high = std::max(high, p.Z());
          if (cross.Magnitude() > 0) normals[static_cast<std::size_t>(i * n + j)] = gp_Dir(cross);
        }
      }
      double ratio = 1.0;
      if (!jacobians.empty()) {
        const auto [lo, hi] = std::minmax_element(jacobians.begin(), jacobians.end());
        if (*hi > 0) ratio = *lo / *hi;
      }
      double turn = 0.0;
      for (int i = 0; i < n; ++i) {
        for (int j = 0; j < n; ++j) {
          const auto& here = normals[static_cast<std::size_t>(i * n + j)];
          if (!here) continue;
          if (i + 1 < n && normals[static_cast<std::size_t>((i + 1) * n + j)])
            turn = std::max(turn, here->Angle(*normals[static_cast<std::size_t>((i + 1) * n + j)]));
          if (j + 1 < n && normals[static_cast<std::size_t>(i * n + j + 1)])
            turn = std::max(turn, here->Angle(*normals[static_cast<std::size_t>(i * n + j + 1)]));
        }
      }
      GProp_GProps props;
      BRepGProp::SurfaceProperties(face, props);
      rows.insert(rows.end(), {static_cast<double>(bspline->UDegree()),
                               static_cast<double>(bspline->VDegree()), ratio,
                               turn * 180.0 / M_PI, low, high,
                               static_cast<double>(jacobians.size()), props.Mass()});
    }
    *required = rows.size();
    if (capacity < rows.size()) return kBufferTooSmall;
    std::copy(rows.begin(), rows.end(), out);
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Over every non-degenerate edge of every unique face: the largest true 3-D gap between the
// edge curve and its face's surface at the edge's pcurve, at `samples` + 1 cosine-spaced
// parameters, and that edge's tolerance. out = [largest gap minus its edge tolerance,
// largest edge tolerance, largest gap].
extern "C" std::int32_t narwhal_occt_adapter_edge_gap_bounds(const std::uint8_t* data,
                                                             std::size_t length,
                                                             std::uint32_t samples,
                                                             double* out) noexcept {
  if (data == nullptr || length == 0 || out == nullptr || samples == 0 || samples > 100000) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap faces;
    map_shapes(shape, TopAbs_FACE, faces);
    double excess = -std::numeric_limits<double>::infinity();
    double worst_tolerance = 0.0, worst_gap = 0.0;
    for (int f = 1; f <= faces.Extent(); ++f) {
      const TopoDS_Face face = TopoDS::Face(faces.FindKey(f));
      const Handle(Geom_Surface) surface = BRep_Tool::Surface(face);
      for (TopExp_Explorer it(face, TopAbs_EDGE); it.More(); it.Next()) {
        const TopoDS_Edge edge = TopoDS::Edge(it.Current());
        if (BRep_Tool::Degenerated(edge)) continue;
        const BRepAdaptor_Curve curve(edge);
        const BRepAdaptor_Curve2d pcurve(edge, face);
        const double first = curve.FirstParameter(), last = curve.LastParameter();
        double gap = 0.0;
        for (std::uint32_t s = 0; s <= samples; ++s) {
          const double fraction = 0.5 - 0.5 * std::cos(M_PI * s / samples);
          const double t = first + (last - first) * fraction;
          const gp_Pnt2d uv = pcurve.Value(t);
          gap = std::max(gap, curve.Value(t).Distance(surface->Value(uv.X(), uv.Y())));
        }
        const double tolerance = BRep_Tool::Tolerance(edge);
        excess = std::max(excess, gap - tolerance);
        worst_tolerance = std::max(worst_tolerance, tolerance);
        worst_gap = std::max(worst_gap, gap);
      }
    }
    out[0] = excess;
    out[1] = worst_tolerance;
    out[2] = worst_gap;
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Per unique BSpline edge (BRepAdaptor_Curve type), in map order: its pole count followed by
// the Z of each pole of BRepAdaptor_Curve::BSpline. *required = total values written.
extern "C" std::int32_t narwhal_occt_adapter_bspline_edge_pole_heights(
    const std::uint8_t* data, std::size_t length, double* out, std::size_t capacity,
    std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || required == nullptr || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap edges;
    map_shapes(shape, TopAbs_EDGE, edges);
    std::vector<double> rows;
    for (int e = 1; e <= edges.Extent(); ++e) {
      const BRepAdaptor_Curve curve(TopoDS::Edge(edges.FindKey(e)));
      if (curve.GetType() != GeomAbs_BSplineCurve) continue;
      const Handle(Geom_BSplineCurve) bspline = curve.BSpline();
      rows.push_back(static_cast<double>(bspline->NbPoles()));
      for (int i = 1; i <= bspline->NbPoles(); ++i) rows.push_back(bspline->Pole(i).Z());
    }
    *required = rows.size();
    if (capacity < rows.size()) return kBufferTooSmall;
    std::copy(rows.begin(), rows.end(), out);
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Topology facts for the movability catalogs. out = [free edge count, F, E, then F face flags
// (1 = BSpline surface, 2 = has a degenerated edge), then E edge flags (1 = degenerated,
// 2 = BRep_Tool::IsClosed)], faces and edges in unique map order. A free edge is a
// non-degenerated edge with exactly one ancestor face. *required = 3 + F + E.
extern "C" std::int32_t narwhal_occt_adapter_topology_facts(const std::uint8_t* data,
                                                            std::size_t length, double* out,
                                                            std::size_t capacity,
                                                            std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || required == nullptr || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap faces, edges;
    map_shapes(shape, TopAbs_FACE, faces);
    map_shapes(shape, TopAbs_EDGE, edges);
    TopTools_IndexedDataMapOfShapeListOfShape ancestors;
    TopExp::MapShapesAndAncestors(shape, TopAbs_EDGE, TopAbs_FACE, ancestors);
    double free_edges = 0;
    for (int i = 1; i <= ancestors.Extent(); ++i) {
      if (!BRep_Tool::Degenerated(TopoDS::Edge(ancestors.FindKey(i))) &&
          ancestors.FindFromIndex(i).Extent() == 1) {
        free_edges += 1;
      }
    }
    std::vector<double> rows{free_edges, static_cast<double>(faces.Extent()),
                             static_cast<double>(edges.Extent())};
    for (int f = 1; f <= faces.Extent(); ++f) {
      const TopoDS_Face face = TopoDS::Face(faces.FindKey(f));
      double flags = BRepAdaptor_Surface(face, true).GetType() == GeomAbs_BSplineSurface ? 1 : 0;
      for (TopExp_Explorer it(face, TopAbs_EDGE); it.More(); it.Next()) {
        if (BRep_Tool::Degenerated(TopoDS::Edge(it.Current()))) {
          flags += 2;
          break;
        }
      }
      rows.push_back(flags);
    }
    for (int e = 1; e <= edges.Extent(); ++e) {
      const TopoDS_Edge edge = TopoDS::Edge(edges.FindKey(e));
      rows.push_back((BRep_Tool::Degenerated(edge) ? 1 : 0) + (BRep_Tool::IsClosed(edge) ? 2 : 0));
    }
    *required = rows.size();
    if (capacity < rows.size()) return kBufferTooSmall;
    std::copy(rows.begin(), rows.end(), out);
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}
