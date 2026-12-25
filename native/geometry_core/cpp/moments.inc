// Second moments and hydrostatics, measured on the exact faces (never a render mesh).
//
// moments: the same seam-safe NURBS replacement and the same two explicit epsilons as
// mass_properties, with OCCT's matrix of inertia read back as well. Unit density.
#include <BRepAlgoAPI_Splitter.hxx>

namespace narwhal_moments {

// {mass, cx, cy, cz, Ixx, Iyy, Izz, Ixy, Ixz, Iyz} about the centre of mass; the products
// are positive integrals (OCCT's matrix stores their negatives off the diagonal).
void write_row(const GProp_GProps& props, double* row) {
  const gp_Pnt c = props.CentreOfMass();
  const gp_Mat m = props.MatrixOfInertia();
  row[0] = props.Mass();
  row[1] = c.X(); row[2] = c.Y(); row[3] = c.Z();
  row[4] = m(1, 1); row[5] = m(2, 2); row[6] = m(3, 3);
  row[7] = -m(1, 2); row[8] = -m(1, 3); row[9] = -m(2, 3);
}

TopoDS_Shape seam_safe(const TopoDS_Shape& shape) {
  BRepTools_ReShape reshape;
  bool converted = false;
  for (TopExp_Explorer it(shape, TopAbs_FACE); it.More(); it.Next()) {
    const TopoDS_Face face = TopoDS::Face(it.Current());
    switch (BRepAdaptor_Surface(face).GetType()) {
      case GeomAbs_Plane: case GeomAbs_Cylinder: case GeomAbs_Sphere: case GeomAbs_Cone:
      case GeomAbs_Torus: continue;
      default: break;
    }
    reshape.Replace(face, diff_nurbs(face));
    converted = true;
  }
  return converted ? reshape.Apply(shape) : shape;
}

gp_Pnt face_point(const TopoDS_Face& face) {
  GProp_GProps props;
  BRepGProp::SurfaceProperties(face, props);
  return props.CentreOfMass();
}

}  // namespace narwhal_moments

// raw = {row[eps0], row[eps1]} (10 values each, see write_row) of the area (`solid` 0) or the
// volume (`solid` 1) of caller-owned BinTools bytes. Rust turns the two rows into values and
// convergence errors.
extern "C" std::int32_t narwhal_occt_adapter_moments(const std::uint8_t* data, std::size_t length,
                                                     std::uint32_t solid, const double* eps,
                                                     double* raw) noexcept {
  if (data == nullptr || length == 0 || eps == nullptr || raw == nullptr || solid > 1U) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    const TopoDS_Shape measured = narwhal_moments::seam_safe(shape);
    for (int k = 0; k < 2; ++k) {
      GProp_GProps props;
      if (solid != 0U) {
        gp_Pnt origin(0.0, 0.0, 0.0);
        origin.Transform(measured.Location().Transformation());
        props = GProp_GProps(origin);
        faces_volume(measured, props, eps[k], true);
      } else {
        span_safe_surface(measured, props, eps[k]);
      }
      narwhal_moments::write_row(props, raw + 10 * k);
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Hydrostatics of caller-owned BinTools hull bytes below the waterline z = `waterline`.
// The faces are split by the waterplane; the displacement and centre of buoyancy integrate
// the submerged faces' cones about an apex ON the waterplane (and on the symmetry plane), so
// the open waterplane cap -- and, with `symmetric`, the symmetry-plane cut -- contribute
// nothing and need not exist. The waterplane is the region of a waterplane face the hull
// section encloses (with `symmetric`, closed by the symmetry line). `longitude` 0: X, 1: Y.
// out (12) = {displacement, buoyancy xyz, wetted area, waterplane area, flotation xyz,
//        waterline length, waterline beam, reason}; reason 0 measured, 1 nothing below the
// waterline, 2 a naked edge below the waterline, 3 no waterplane (a point contact).
// With `symmetric` the half hull's values are doubled and the transverse coordinates are 0.
extern "C" std::int32_t narwhal_occt_adapter_hydrostatics(const std::uint8_t* data,
                                                          std::size_t length, double waterline,
                                                          std::uint32_t symmetric,
                                                          std::uint32_t longitude,
                                                          double* out) noexcept {
  if (data == nullptr || length == 0 || out == nullptr || symmetric > 1U || longitude > 1U ||
      !std::isfinite(waterline)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    for (int k = 0; k < 12; ++k) out[k] = 0.0;
    Bnd_Box box;
    BRepBndLib::AddOptimal(shape, box, false, false);
    if (box.IsVoid()) return kInvalidArgument;
    double x0, y0, z0, x1, y1, z1;
    box.Get(x0, y0, z0, x1, y1, z1);
    const double size = std::max({x1 - x0, y1 - y0, z1 - z0, 1.0});
    const double tol = 1.0e-7 * size;
    if (waterline <= z0 + tol) {
      out[11] = 1.0;
      return kOk;
    }
    const int trans = longitude == 0U ? 1 : 0;  // the transverse axis (y for X, x for Y)
    const double big = 4.0 * size + std::abs(x0) + std::abs(x1) + std::abs(y0) + std::abs(y1);
    // The waterplane face: with `symmetric`, only the half on the hull's side, its one edge
    // on the symmetry line.
    double lo[2] = {-big, -big}, hi[2] = {big, big};
    if (symmetric != 0U) {
      const double tlo = trans == 1 ? y0 : x0, thi = trans == 1 ? y1 : x1;
      if (thi > -tlo) lo[trans] = 0.0; else hi[trans] = 0.0;
    }
    const TopoDS_Face plane =
        BRepBuilderAPI_MakeFace(gp_Pln(gp_Pnt(0.0, 0.0, waterline), gp::DZ()), lo[0], hi[0],
                                lo[1], hi[1]);
    TopTools_ListOfShape args, tools;
    args.Append(shape);
    tools.Append(plane);
    BRepAlgoAPI_Splitter hull_split;
    hull_split.SetArguments(args);
    hull_split.SetTools(tools);
    hull_split.Build();
    if (!hull_split.IsDone()) return kKernelFailure;
    TopoDS_Compound below;
    BRep_Builder builder;
    builder.MakeCompound(below);
    bool any = false;
    for (TopExp_Explorer it(hull_split.Shape(), TopAbs_FACE); it.More(); it.Next()) {
      const TopoDS_Face face = TopoDS::Face(it.Current());
      if (narwhal_moments::face_point(face).Z() < waterline - tol) {
        if (symmetric != 0U) {
          // A face lying in the symmetry plane is the cut, not hull: it is not wetted.
          Bnd_Box fb;
          BRepBndLib::AddOptimal(face, fb, false, false);
          double a0, b0, c0, a1, b1, c1;
          fb.Get(a0, b0, c0, a1, b1, c1);
          const double t0 = trans == 1 ? b0 : a0, t1 = trans == 1 ? b1 : a1;
          if (std::abs(t0) <= tol && std::abs(t1) <= tol) continue;
        }
        builder.Add(below, face);
        any = true;
      }
    }
    if (!any) {
      out[11] = 1.0;
      return kOk;
    }
    // Every edge below the waterline joins two submerged faces (except on the symmetry plane).
    TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
    TopExp::MapShapesAndAncestors(below, TopAbs_EDGE, TopAbs_FACE, edge_faces);
    for (int i = 1; i <= edge_faces.Extent(); ++i) {
      const TopoDS_Edge& edge = TopoDS::Edge(edge_faces.FindKey(i));
      if (BRep_Tool::Degenerated(edge) || edge_faces.FindFromIndex(i).Extent() >= 2) continue;
      Bnd_Box eb;
      BRepBndLib::AddOptimal(edge, eb, false, false);
      double a0, b0, c0, a1, b1, c1;
      eb.Get(a0, b0, c0, a1, b1, c1);
      if (c0 >= waterline - tol) continue;  // on the waterline
      if (symmetric != 0U) {
        const double t0 = trans == 1 ? b0 : a0, t1 = trans == 1 ? b1 : a1;
        if (std::abs(t0) <= tol && std::abs(t1) <= tol) continue;  // on the symmetry plane
      }
      out[11] = 2.0;
      return kOk;
    }
    const double factor = symmetric != 0U ? 2.0 : 1.0;
    GProp_GProps volume(gp_Pnt(0.0, 0.0, 0.0));
    faces_volume_about(below, volume, 1.0e-11, gp_Pnt(0.0, 0.0, waterline), false);
    GProp_GProps wetted;
    span_safe_surface(below, wetted, 1.0e-11);
    // The waterplane: the pieces of the plane face the hull's section cuts that touch no
    // far edge of that face.
    TopTools_ListOfShape plane_args, plane_tools;
    plane_args.Append(plane);
    plane_tools.Append(shape);
    BRepAlgoAPI_Splitter plane_split;
    plane_split.SetArguments(plane_args);
    plane_split.SetTools(plane_tools);
    plane_split.Build();
    if (!plane_split.IsDone()) return kKernelFailure;
    TopoDS_Compound water;
    builder.MakeCompound(water);
    Bnd_Box water_box;
    bool wet = false;
    for (TopExp_Explorer it(plane_split.Shape(), TopAbs_FACE); it.More(); it.Next()) {
      const TopoDS_Face piece = TopoDS::Face(it.Current());
      Bnd_Box pb;
      BRepBndLib::AddOptimal(piece, pb, false, false);
      double a0, b0, c0, a1, b1, c1;
      pb.Get(a0, b0, c0, a1, b1, c1);
      if (a0 < x0 - tol || a1 > x1 + tol || b0 < y0 - tol || b1 > y1 + tol) continue;
      builder.Add(water, piece);
      water_box.Add(pb);
      wet = true;
    }
    GProp_GProps plane_props;
    if (wet) BRepGProp::SurfaceProperties(water, plane_props);
    if (!wet || !(plane_props.Mass() > tol * tol)) {
      out[11] = 3.0;
      return kOk;
    }
    double a0, b0, c0, a1, b1, c1;
    water_box.Get(a0, b0, c0, a1, b1, c1);
    const double span[2] = {a1 - a0, b1 - b0};
    const double far_side[2] = {std::max(std::abs(a0), std::abs(a1)),
                                std::max(std::abs(b0), std::abs(b1))};
    const gp_Pnt cb = volume.CentreOfMass();
    const gp_Pnt cf = plane_props.CentreOfMass();
    double b[3] = {cb.X(), cb.Y(), cb.Z()};
    double f[3] = {cf.X(), cf.Y(), cf.Z()};
    if (symmetric != 0U) b[trans] = f[trans] = 0.0;
    out[0] = factor * std::abs(volume.Mass());
    out[1] = b[0]; out[2] = b[1]; out[3] = b[2];
    out[4] = factor * wetted.Mass();
    out[5] = factor * plane_props.Mass();
    out[6] = f[0]; out[7] = f[1]; out[8] = waterline;
    out[9] = span[longitude == 0U ? 0 : 1];
    out[10] = symmetric != 0U ? 2.0 * far_side[trans] : span[trans];
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}
