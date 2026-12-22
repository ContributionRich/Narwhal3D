// Exact test fixtures and witnesses for the document/AI host suites.
//
// These replace Python OCCT-binding constructions in spike/ host tests: every fixture
// is an exact B-rep built by stock OCCT and handed back as trusted BinTools bytes, and
// every witness reads stock OCCT facts independently of the production code it checks.
// Nothing here is reachable from the application; it exists only for tests.
#include <BRepClass3d_SolidClassifier.hxx>
#include <BRepMesh_IncrementalMesh.hxx>
#include <BRepPrimAPI_MakeHalfSpace.hxx>
#include <GeomAPI_PointsToBSplineSurface.hxx>
#include <Geom_BezierCurve.hxx>
#include <TopoDS_Compound.hxx>
#include <TopoDS_Iterator.hxx>

namespace {

void document_fixture_clear_cache_flags(const TopoDS_Shape& parent) {
  for (TopoDS_Iterator children(parent); children.More(); children.Next()) {
    TopoDS_Shape part = children.Value();
    part.Checked(false);
    part.Modified(false);
    document_fixture_clear_cache_flags(part);
  }
}

TopoDS_Face document_fixture_rectangle(const double* p) {
  return BRepBuilderAPI_MakeFace(gp_Pln(), p[0], p[1], p[2], p[3]).Face();
}

std::string document_fixture_doubles(const std::vector<double>& values) {
  return std::string(reinterpret_cast<const char*>(values.data()), values.size() * sizeof(double));
}

std::string document_fixture_build(std::uint32_t kind, const std::uint8_t* data, std::size_t length,
                                   const double* params, std::size_t count) {
  const auto input = [&]() {
    if (data == nullptr || length == 0) throw std::invalid_argument("fixture needs a shape");
    return deserialize_shape(data, length);
  };
  const auto need = [&](bool ok) { if (!ok) throw std::invalid_argument("fixture parameters"); };
  switch (kind) {
    case 1: {  // what the viewport mesher leaves behind on a live master
      TopoDS_Shape shape = input();
      BRepMesh_IncrementalMesh(shape, 0.01, false, 0.5, true);
      return serialize_shape(shape);
    }
    case 2: {  // toggle one top-level flag: Closed, Convex, Orientable, Infinite, Checked, Modified
      need(count == 1);
      TopoDS_Shape shape = input();
      switch (static_cast<int>(params[0])) {
        case 0: shape.Closed(!shape.Closed()); break;
        case 1: shape.Convex(!shape.Convex()); break;
        case 2: shape.Orientable(!shape.Orientable()); break;
        case 3: shape.Infinite(!shape.Infinite()); break;
        case 4: shape.Checked(!shape.Checked()); break;
        case 5: shape.Modified(!shape.Modified()); break;
        default: need(false);
      }
      return serialize_shape(shape);
    }
    case 3: {  // the first face analysed and edited in place (shared TShape)
      const TopoDS_Shape shape = input();
      TopExp_Explorer faces(shape, TopAbs_FACE);
      need(faces.More());
      TopoDS_Shape face = faces.Current();
      face.Checked(true);
      face.Modified(true);
      return serialize_shape(shape);
    }
    case 4: {  // independent recursive cache-flag clearing oracle
      TopoDS_Shape shape = input();
      shape.Checked(false);
      shape.Modified(false);
      document_fixture_clear_cache_flags(shape);
      return serialize_shape(shape);
    }
    case 5: {  // quadratic Bezier edge (0,0,0) (x,4,0) (4,0,0)
      need(count == 1 && std::isfinite(params[0]));
      TColgp_Array1OfPnt points(1, 3);
      points.SetValue(1, gp_Pnt(0, 0, 0));
      points.SetValue(2, gp_Pnt(params[0], 4, 0));
      points.SetValue(3, gp_Pnt(4, 0, 0));
      return serialize_shape(BRepBuilderAPI_MakeEdge(Handle(Geom_BezierCurve)(new Geom_BezierCurve(points))).Edge());
    }
    case 6: {  // XY-plane rectangles [u0,u1,v0,v1]...: one face, or a compound of several
      need(count >= 4 && count % 4 == 0);
      if (count == 4) return serialize_shape(document_fixture_rectangle(params));
      BRep_Builder builder;
      TopoDS_Compound compound;
      builder.MakeCompound(compound);
      for (std::size_t i = 0; i < count; i += 4) builder.Add(compound, document_fixture_rectangle(params + i));
      return serialize_shape(compound);
    }
    case 7: {  // empty compound
      BRep_Builder builder;
      TopoDS_Compound compound;
      builder.MakeCompound(compound);
      return serialize_shape(compound);
    }
    case 8: {  // patch i of n: the first face's own surface over a U slice of its bounds
      need(count == 2 && params[1] >= 1 && params[0] >= 0 && params[0] < params[1]);
      TopExp_Explorer faces(input(), TopAbs_FACE);
      need(faces.More());
      const TopoDS_Face face = TopoDS::Face(faces.Current());
      double u0, u1, v0, v1;
      BRepTools::UVBounds(face, u0, u1, v0, v1);
      const double i = params[0], n = params[1];
      return serialize_shape(BRepBuilderAPI_MakeFace(BRep_Tool::Surface(face), u0 + (u1 - u0) * i / n,
                                                     u0 + (u1 - u0) * (i + 1) / n, v0, v1, 1e-7).Face());
    }
    case 9: {  // a box cut by a wavy interpolated bicubic surface: [size, rows, cols]
      need(count == 3 && params[0] > 0 && params[1] >= 4 && params[2] >= 4 &&
           params[1] <= 64 && params[2] <= 64);
      const double size = params[0];
      const int rows = static_cast<int>(params[1]), cols = static_cast<int>(params[2]);
      TColgp_Array2OfPnt grid(1, rows, 1, cols);
      for (int i = 0; i < rows; ++i) {
        for (int j = 0; j < cols; ++j) {
          const double x = -1.2 * size + 2.4 * size * i / (rows - 1);
          const double y = -1.2 * size + 2.4 * size * j / (cols - 1);
          grid.SetValue(i + 1, j + 1, gp_Pnt(x, y, 0.7 * size + 0.3 * size *
                                             std::sin(1.3 * x / size + 0.4) * std::cos(0.9 * y / size)));
        }
      }
      const TopoDS_Face face =
          BRepBuilderAPI_MakeFace(GeomAPI_PointsToBSplineSurface(grid).Surface(), 1e-7).Face();
      const TopoDS_Solid half = BRepPrimAPI_MakeHalfSpace(face, gp_Pnt(0, 0, 3 * size)).Solid();
      const TopoDS_Shape box =
          BRepPrimAPI_MakeBox(gp_Pnt(-size, -0.8 * size, 0), 2 * size, 1.6 * size, 1.4 * size).Shape();
      TopExp_Explorer solids(BRepAlgoAPI_Cut(box, half).Shape(), TopAbs_SOLID);
      need(solids.More());
      return serialize_shape(solids.Current());
    }
    case 10: {  // Z-axis cylindrical faces: [x, y, radius, zmin, zmax] each (little-endian f64)
      std::vector<double> rows;
      for (TopExp_Explorer faces(input(), TopAbs_FACE); faces.More(); faces.Next()) {
        const TopoDS_Face face = TopoDS::Face(faces.Current());
        const BRepAdaptor_Surface surface(face);
        if (surface.GetType() != GeomAbs_Cylinder) continue;
        const gp_Cylinder cylinder = surface.Cylinder();
        if (std::abs(cylinder.Axis().Direction().Z()) <= 0.999999) continue;
        Bnd_Box box;
        BRepBndLib::AddOptimal(face, box, false, false);
        double x0, y0, z0, x1, y1, z1;
        box.Get(x0, y0, z0, x1, y1, z1);
        rows.insert(rows.end(), {cylinder.Location().X(), cylinder.Location().Y(), cylinder.Radius(), z0, z1});
      }
      return document_fixture_doubles(rows);
    }
    case 11: {  // point states [tol, x, y, z, ...] -> TopAbs_State per point (f64)
      need(count >= 4 && (count - 1) % 3 == 0 && params[0] > 0);
      const TopoDS_Shape shape = input();
      std::vector<double> states;
      for (std::size_t i = 1; i < count; i += 3) {
        BRepClass3d_SolidClassifier classifier(shape, gp_Pnt(params[i], params[i + 1], params[i + 2]), params[0]);
        states.push_back(static_cast<double>(classifier.State()));
      }
      return document_fixture_doubles(states);
    }
    default:
      throw std::invalid_argument("unknown fixture");
  }
}

}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_document_test_fixture(
    std::uint32_t kind, const std::uint8_t* data, std::size_t length, const double* params,
    std::size_t count, std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  try {
    return copy_serialized(document_fixture_build(kind, data, length, params, count), output, capacity, required);
  } catch (const std::invalid_argument&) { return kInvalidArgument;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
