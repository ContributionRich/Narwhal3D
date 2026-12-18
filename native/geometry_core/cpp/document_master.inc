// Document masters (native host): whole-shape rigid/similarity transform and the
// .narwhal schema-1 shape summary. Mirrors narwhal3d/kernel/occt_backend.py `transform`
// (similarity path), `face_types`, `tight_bbox`, `is_airtight` and
// `document_schema1_volume` so a natively written summary equals the app's.
// No Cap/Join exact budget here: the app measures and moves masters of any size up to its
// 256 MiB member limit (MEASURED: an owner document's master exceeds that budget). As every
// BinTools read here, untrusted input belongs behind the caller's process supervisor.
#include <BRepCheck_Shell.hxx>
namespace {
// occt_backend.is_airtight: valid, exactly one solid, and every shell closed (the
// Closed() flag, else BRepCheck_Shell).
bool schema1_airtight(const TopoDS_Shape& shape) {
  if (!BRepCheck_Analyzer(shape).IsValid()) return false;
  int solids = 0;
  for (TopExp_Explorer e(shape, TopAbs_SOLID); e.More(); e.Next()) ++solids;
  if (solids != 1) return false;
  for (TopExp_Explorer e(shape, TopAbs_SHELL); e.More(); e.Next()) {
    const TopoDS_Shell shell = TopoDS::Shell(e.Current());
    if (!shell.Closed() && BRepCheck_Shell(shell).Closed() != BRepCheck_NoError) return false;
  }
  return true;
}
bool elementary(GeomAbs_SurfaceType t) {
  return t == GeomAbs_Plane || t == GeomAbs_Cylinder || t == GeomAbs_Cone || t == GeomAbs_Sphere ||
         t == GeomAbs_Torus;
}
}  // namespace

// output (struct-free, 24 doubles): [0] shape_enum, [1] valid, [2] airtight, [3..15) face
// counts by GeomAbs_SurfaceType value 0..11, [15..21) bounds, [21] volume (NaN unless
// airtight), [22] face count, [23] reserved.
extern "C" std::int32_t narwhal_occt_adapter_shape_summary(
    const std::uint8_t* input, std::size_t length, double* output) noexcept {
  if (input == nullptr || length == 0 || output == nullptr) return kInvalidArgument;
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    for (int i = 0; i < 24; ++i) output[i] = 0.0;
    output[0] = static_cast<double>(shape.ShapeType());
    output[1] = BRepCheck_Analyzer(shape).IsValid() ? 1.0 : 0.0;
    output[2] = schema1_airtight(shape) ? 1.0 : 0.0;
    bool all_elementary = true;
    int faces = 0;
    for (TopExp_Explorer e(shape, TopAbs_FACE); e.More(); e.Next()) {
      const GeomAbs_SurfaceType t = BRepAdaptor_Surface(TopoDS::Face(e.Current())).GetType();
      const int index = static_cast<int>(t);
      if (index < 0 || index > 11) return kPolicyRefused;
      output[3 + index] += 1.0;
      all_elementary = all_elementary && elementary(t);
      ++faces;
    }
    output[22] = faces;
    Bnd_Box box;
    box.SetGap(0.0);
    BRepBndLib::AddOptimal(shape, box, false, false);
    const gp_Pnt a = box.CornerMin(), b = box.CornerMax();
    double lo[3] = {a.X(), a.Y(), a.Z()}, hi[3] = {b.X(), b.Y(), b.Z()};
    if (!all_elementary) {
      // occt_backend._exact_bounds (serial): distance to a far plane on each side.
      double span = 0.0;
      for (int ax = 0; ax < 3; ++ax) span = std::max(span, hi[ax] - lo[ax]);
      span += 1.0;
      const double mid[3] = {(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0};
      double out_lo[3] = {lo[0], lo[1], lo[2]}, out_hi[3] = {hi[0], hi[1], hi[2]};
      for (int ax = 0; ax < 3; ++ax) {
        for (const double sign : {-1.0, 1.0}) {
          const double base = (sign < 0 ? lo : hi)[ax] + sign * span;
          double origin[3] = {mid[0], mid[1], mid[2]};
          origin[ax] = base;
          double normal[3] = {0.0, 0.0, 0.0};
          normal[ax] = 1.0;
          const TopoDS_Face face = BRepBuilderAPI_MakeFace(
              gp_Pln(gp_Pnt(origin[0], origin[1], origin[2]), gp_Dir(normal[0], normal[1], normal[2])),
              -4 * span, 4 * span, -4 * span, 4 * span).Face();
          BRepExtrema_DistShapeShape ext(shape, face);
          if (!ext.IsDone()) ext.Perform();
          if (!ext.IsDone()) continue;
          if (sign < 0) out_lo[ax] = base + ext.Value();
          else out_hi[ax] = base - ext.Value();
        }
      }
      for (int ax = 0; ax < 3; ++ax) { lo[ax] = out_lo[ax]; hi[ax] = out_hi[ax]; }
    }
    for (int ax = 0; ax < 3; ++ax) { output[15 + ax] = lo[ax]; output[18 + ax] = hi[ax]; }
    output[21] = std::numeric_limits<double>::quiet_NaN();
    if (output[2] != 0.0) {
      GProp_GProps properties;
      BRepGProp::VolumeProperties(shape, properties, 1e-13);   // document_schema1_volume
      output[21] = properties.Mass();
    }
    return kOk;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// occt_backend.transform: a similarity through gp_Trsf + BRepBuilderAPI_Transform; any other
// affine map (non-uniform scale, shear) through gp_GTrsf + BRepBuilderAPI_GTransform on a
// copy without display polygons, which converts the faces to EXACT B-splines (a scaled
// cylinder becomes one elliptic B-spline face, never strips), then the app's face
// recognition at 1e-9 (a scaled box stays {PLANE: 6}). `similarity` is decided by the
// caller (occt_backend.is_similarity). BinTools written without triangles at `format`.
extern "C" std::int32_t narwhal_occt_adapter_transform_shape(
    const std::uint8_t* input, std::size_t length, const double* m, std::uint32_t similarity,
    std::uint32_t format, std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || m == nullptr || required == nullptr || similarity > 1 ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    TopoDS_Shape out;
    if (similarity == 1) {
      gp_Trsf trsf;
      trsf.SetValues(m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8], m[9], m[10], m[11]);
      BRepBuilderAPI_Transform builder(shape, trsf, true);
      builder.Build();
      if (!builder.IsDone()) return kKernelFailure;
      out = builder.Shape();
    } else {
      gp_GTrsf g;
      g.SetVectorialPart(gp_Mat(m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]));
      g.SetTranslationPart(gp_XYZ(m[3], m[7], m[11]));
      const TopoDS_Shape clean = BRepBuilderAPI_Copy(shape, true, false).Shape();
      BRepBuilderAPI_GTransform builder(clean, g, true);
      builder.Build();
      if (!builder.IsDone()) return kKernelFailure;
      out = replay_recognise_faces(builder.Shape(), 1e-9);
      if (out.IsNull() || !BRepCheck_Analyzer(out).IsValid()) return kKernelFailure;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
