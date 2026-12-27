// Native IGES export (#969): exact B-reps, curves and points through OCCT's IGES writer.
// The writer's header, real format and units are set on the model itself, because the
// OCCT defaults are the OS user name, the wall clock and 9 significant digits.

#include <BRepBuilderAPI_MakeEdge.hxx>
#include <BRepPrimAPI_MakePrism.hxx>
#include <Convert_ParameterisationType.hxx>
#include <GeomConvert.hxx>
#include <Geom_BSplineCurve.hxx>
#include <Geom_Ellipse.hxx>
#include <Geom_OffsetCurve.hxx>
#include <Geom_OffsetSurface.hxx>
#include <Geom_RectangularTrimmedSurface.hxx>
#include <Geom_SweptSurface.hxx>
#include <Geom_TrimmedCurve.hxx>
#include <IGESControl_Reader.hxx>
#include <IGESControl_Writer.hxx>
#include <IGESData_BasicEditor.hxx>
#include <IGESData_GlobalSection.hxx>
#include <IGESData_IGESEntity.hxx>
#include <IGESData_IGESModel.hxx>
#include <IGESData_IGESWriter.hxx>
#include <IGESGeom_BSplineCurve.hxx>
#include <IGESGeom_BSplineSurface.hxx>
#include <IGESGraph_Color.hxx>
#include <IGESSelect_WorkLibrary.hxx>
#include <Interface_CheckIterator.hxx>
#include <TCollection_HAsciiString.hxx>
#include <Transfer_FinderProcess.hxx>

namespace {

// Mirrors `NativeOptions` in src/iges.rs.
struct IgesOptions {
  double model_unit_mm;
  double resolution;      // in the file's unit
  const char* author;
  const char* organization;
  const char* file_name;
  const char* notes;      // start-section lines, each ending in '\n'
  const double* colors;   // 3 per input, percent; the first below 0 for none
  std::int32_t unit_flag; // IGES global parameter 14
  std::int32_t solids;    // 1: solids as entity 186, 0: trimmed surfaces only
  std::int32_t max_degree;  // 0 for no limit
};

struct IgesRefusal {
  std::string reason;
};

[[noreturn]] void iges_refuse(const std::string& reason) { throw IgesRefusal{reason}; }

bool iges_full_turn(const double first, const double last) {
  return std::abs(last - first - 2. * M_PI) <= 1e-6;
}

Handle(Geom_Curve) iges_basis(Handle(Geom_Curve) curve) {
  while (curve->IsKind(STANDARD_TYPE(Geom_TrimmedCurve))) {
    curve = Handle(Geom_TrimmedCurve)::DownCast(curve)->BasisCurve();
  }
  return curve;
}

Handle(Geom_Surface) iges_basis(Handle(Geom_Surface) surface) {
  for (;;) {
    if (surface->IsKind(STANDARD_TYPE(Geom_RectangularTrimmedSurface))) {
      surface = Handle(Geom_RectangularTrimmedSurface)::DownCast(surface)->BasisSurface();
    } else if (surface->IsKind(STANDARD_TYPE(Geom_OffsetSurface))) {
      surface = Handle(Geom_OffsetSurface)::DownCast(surface)->BasisSurface();
    } else {
      return surface;
    }
  }
}

// OCCT's writer replaces offset curves and complete ellipses by an approximation. An edge
// on a complete ellipse gets its exact rational B-spline here instead (over the same
// parameter interval); the shape is this call's own copy.
void iges_prepare_edges(const TopoDS_Shape& shape) {
  ShapeMap edges;
  map_shapes(shape, TopAbs_EDGE, edges);
  for (int i = 1; i <= edges.Extent(); ++i) {
    const TopoDS_Edge edge = TopoDS::Edge(edges.FindKey(i));
    if (BRep_Tool::Degenerated(edge)) continue;
    TopLoc_Location location;
    double first = 0., last = 0.;
    const Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, location, first, last);
    if (curve.IsNull()) iges_refuse("an edge has no exact 3-D curve");
    const Handle(Geom_Curve) basis = iges_basis(curve);
    if (basis->IsKind(STANDARD_TYPE(Geom_OffsetCurve))) {
      iges_refuse("IGES export of an offset curve is not implemented yet");
    }
    if (!basis->IsKind(STANDARD_TYPE(Geom_Ellipse)) || !iges_full_turn(first, last)) continue;
    const Handle(Geom_BSplineCurve) exact = GeomConvert::CurveToBSplineCurve(
        new Geom_TrimmedCurve(basis, first, last), Convert_TgtThetaOver2_4);
    NCollection_Array1<double> knots(1, exact->NbKnots());
    for (int k = 1; k <= exact->NbKnots(); ++k) knots.SetValue(k, exact->Knot(k));
    BSplCLib::Reparametrize(first, last, knots);
    exact->SetKnots(knots);
    BRep_Builder().UpdateEdge(edge, exact, location, BRep_Tool::Tolerance(edge));
  }
}

void iges_check_surfaces(const TopoDS_Shape& shape) {
  for (TopExp_Explorer it(shape, TopAbs_FACE); it.More(); it.Next()) {
    const TopoDS_Face face = TopoDS::Face(it.Current());
    Handle(Geom_Surface) surface = BRep_Tool::Surface(face);
    if (surface.IsNull()) iges_refuse("a face has no exact surface");
    surface = iges_basis(surface);
    if (!surface->IsKind(STANDARD_TYPE(Geom_SweptSurface))) continue;
    const Handle(Geom_Curve) basis =
        iges_basis(Handle(Geom_SweptSurface)::DownCast(surface)->BasisCurve());
    double u0, u1, v0, v1;
    BRepTools::UVBounds(face, u0, u1, v0, v1);
    if (basis->IsKind(STANDARD_TYPE(Geom_OffsetCurve)) ||
        (basis->IsKind(STANDARD_TYPE(Geom_Ellipse)) &&
         (iges_full_turn(u0, u1) || iges_full_turn(v0, v1)))) {
      iges_refuse(
          "IGES export of a surface swept from an offset curve or a complete ellipse is not "
          "implemented yet");
    }
  }
}

// The shape's independent pieces, solids first.
std::vector<TopoDS_Shape> iges_pieces(const TopoDS_Shape& shape) {
  const TopAbs_ShapeEnum kinds[] = {TopAbs_SOLID, TopAbs_SHELL, TopAbs_FACE,
                                    TopAbs_WIRE,  TopAbs_EDGE,  TopAbs_VERTEX};
  std::vector<TopoDS_Shape> pieces;
  for (int k = 0; k < 6; ++k) {
    const TopAbs_ShapeEnum avoid = k == 0 ? TopAbs_SHAPE : kinds[k - 1];
    for (TopExp_Explorer it(shape, kinds[k], avoid); it.More(); it.Next()) {
      pieces.push_back(it.Current());
    }
  }
  return pieces;
}

int iges_count(const TopoDS_Shape& shape, const TopAbs_ShapeEnum kind) {
  ShapeMap map;
  map_shapes(shape, kind, map);
  return map.Extent();
}

Handle(TCollection_HAsciiString) iges_text(const char* const text) {
  return new TCollection_HAsciiString(text);
}

std::string iges_file(const std::vector<TopoDS_Shape>& shapes,
                      const IgesOptions& options,
                      std::int64_t& current) {
  IGESControl_Writer surfaces("MM", 0);
  const Handle(IGESData_IGESModel) model = surfaces.Model();
  model->ChangeGlobalSection().SetUnitFlag(options.unit_flag);
  model->ChangeGlobalSection().SetUnitName(
      iges_text(IGESData_BasicEditor::UnitFlagName(options.unit_flag)));
  model->ChangeGlobalSection().SetCascadeUnit(options.model_unit_mm);
  IGESControl_Writer solids(model, 1);

  for (std::size_t i = 0; i < shapes.size(); ++i) {
    current = static_cast<std::int64_t>(i);
    iges_prepare_edges(shapes[i]);
    iges_check_surfaces(shapes[i]);
    const std::vector<TopoDS_Shape> pieces = iges_pieces(shapes[i]);
    if (pieces.empty()) iges_refuse("it holds no geometry");
    Handle(IGESGraph_Color) color;
    if (options.colors[3 * i] >= 0.) {
      color = new IGESGraph_Color;
      color->Init(options.colors[3 * i], options.colors[3 * i + 1], options.colors[3 * i + 2],
                  Handle(TCollection_HAsciiString)());
      surfaces.AddEntity(color);
    }
    for (const TopoDS_Shape& piece : pieces) {
      const bool brep = options.solids != 0 && piece.ShapeType() == TopAbs_SOLID;
      IGESControl_Writer& writer = brep ? solids : surfaces;
      const int before = model->NbEntities();
      if (!writer.AddShape(piece) || !writer.TransferProcess()->CheckList(false).IsEmpty(true)) {
        iges_refuse("the IGES writer could not transfer it");
      }
      const int faces = iges_count(piece, TopAbs_FACE);
      int written = 0;
      for (int e = before + 1; e <= model->NbEntities(); ++e) {
        const Handle(IGESData_IGESEntity) entity = model->Entity(e);
        const int type = entity->TypeNumber();
        if (type == (brep ? 510 : 144)) ++written;
        if (options.max_degree > 0) {
          int degree = 0;
          if (const auto c = Handle(IGESGeom_BSplineCurve)::DownCast(entity); !c.IsNull()) {
            degree = c->Degree();
          } else if (const auto s = Handle(IGESGeom_BSplineSurface)::DownCast(entity);
                     !s.IsNull()) {
            degree = std::max(s->DegreeU(), s->DegreeV());
          }
          if (degree > options.max_degree) {
            iges_refuse("it needs degree " + std::to_string(degree) + ", above MaxDegree=" +
                        std::to_string(options.max_degree));
          }
        }
        const bool colored = faces == 0 ? type != 124
                             : brep     ? type == 186 || type == 514 || type == 510
                                        : type == 144;
        if (colored && !color.IsNull()) entity->InitColor(color);
      }
      if (written < faces) {
        iges_refuse("the IGES writer dropped " + std::to_string(faces - written) + " of " +
                    std::to_string(faces) + " faces");
      }
    }
  }
  current = -1;

  Handle(NCollection_HSequence<Handle(TCollection_HAsciiString)>) start =
      new NCollection_HSequence<Handle(TCollection_HAsciiString)>;
  std::istringstream notes(options.notes);
  for (std::string line; std::getline(notes, line);) start->Append(iges_text(line.c_str()));
  model->SetStartSection(start, false);
  IGESData_GlobalSection& header = model->ChangeGlobalSection();
  header.SetSendName(iges_text(options.file_name));
  header.SetFileName(iges_text(options.file_name));
  header.SetReceiveName(iges_text(""));
  header.SetSystemId(iges_text("Narwhal3D"));
  header.SetInterfaceVersion(iges_text("Narwhal3D"));
  header.SetAuthorName(iges_text(options.author));
  header.SetCompanyName(iges_text(options.organization));
  header.SetDate(iges_text("19700101.000000"));
  header.SetLastChangeDate(iges_text("19700101.000000"));
  header.SetResolution(options.resolution);  // AddShape writes its own estimate
  surfaces.ComputeModel();
  IGESData_IGESWriter file(model);
  // 16 significant digits. A 17th could overflow OCCT's 24-byte number buffer.
  file.FloatWriter().SetFormat("%.15E");
  file.SendModel(IGESSelect_WorkLibrary::DefineProtocol());
  std::ostringstream stream(std::ios::out | std::ios::binary);
  if (!file.Print(stream) || !stream.good()) iges_refuse("the IGES writer failed");
  return stream.str();
}

}  // namespace

// Returns an owned blob (free with blob_free), or nullptr with *status set, the refused
// input's index in *object (-1 for none) and the reason in `detail`.
extern "C" void* narwhal_occt_adapter_iges_export(const std::uint8_t* const* const inputs,
                                                  const std::size_t* const lengths,
                                                  const std::size_t count,
                                                  const IgesOptions* const options,
                                                  std::int64_t* const object,
                                                  char* const detail,
                                                  const std::size_t detail_capacity,
                                                  std::int32_t* const status) noexcept {
  *status = kUnexpectedFailure;
  *object = -1;
  detail[0] = '\0';
  try {
    std::lock_guard<std::mutex> guard(step_statics_lock());
    std::vector<TopoDS_Shape> shapes;
    for (std::size_t i = 0; i < count; ++i) {
      *object = static_cast<std::int64_t>(i);
      try {
        shapes.push_back(deserialize_shape(inputs[i], lengths[i]));
      } catch (...) {
        *status = kMalformedBrep;
        return nullptr;
      }
    }
    auto* blob = new NativeBlob{iges_file(shapes, *options, *object)};
    *status = kOk;
    return blob;
  } catch (const IgesRefusal& refusal) {
    std::snprintf(detail, detail_capacity, "%s", refusal.reason.c_str());
    *status = kPolicyRefused;
  } catch (const Standard_Failure&) {
    *status = kKernelFailure;
  } catch (...) {
    *status = kUnexpectedFailure;
  }
  return nullptr;
}

// Test probe: an IGES file as one BinTools shape, numbers in `unit_mm`.
extern "C" void* narwhal_occt_adapter_iges_read_probe(const char* const path,
                                                      const double unit_mm) noexcept {
  try {
    std::lock_guard<std::mutex> guard(step_statics_lock());
    IGESControl_Reader reader;
    if (reader.ReadFile(path) != IFSelect_RetDone) return nullptr;
    reader.IGESModel()->ChangeGlobalSection().SetCascadeUnit(unit_mm);
    reader.TransferRoots();
    const TopoDS_Shape shape = reader.OneShape();
    if (shape.IsNull()) return nullptr;
    return new NativeBlob{serialize_shape(shape)};
  } catch (...) {
    return nullptr;
  }
}

// Test fixture shapes no recipe makes: 0 an elliptic tube, 1 an edge on an offset curve.
extern "C" void* narwhal_occt_adapter_iges_fixture(const std::uint32_t which) noexcept {
  try {
    const Handle(Geom_Ellipse) ellipse = new Geom_Ellipse(gp_Ax2(), 3., 2.);
    if (which == 0) {
      const TopoDS_Edge rim = BRepBuilderAPI_MakeEdge(ellipse);
      return new NativeBlob{serialize_shape(BRepPrimAPI_MakePrism(rim, gp_Vec(0., 0., 5.)))};
    }
    const Handle(Geom_Curve) offset = new Geom_OffsetCurve(ellipse, 1., gp_Dir(0., 0., 1.));
    return new NativeBlob{serialize_shape(BRepBuilderAPI_MakeEdge(offset, 0., 1.))};
  } catch (...) {
    return nullptr;
  }
}
