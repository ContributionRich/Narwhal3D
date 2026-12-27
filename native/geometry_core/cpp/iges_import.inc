// Native IGES import (#970): the file's own entities as exact B-reps, curves and points.
// Every entity is transferred alone, so its level and directory number stay known. OCCT
// removes spline knots within a tolerance by default; that is switched off here.

#include <BRepTools_WireExplorer.hxx>
#include <IGESAppli_LevelFunction.hxx>
#include <IGESBasic_Group.hxx>
#include <IGESControl_Controller.hxx>
#include <IGESData_LevelListEntity.hxx>
#include <IGESSolid_EdgeList.hxx>
#include <IGESSolid_Loop.hxx>
#include <IGESSolid_ManifoldSolid.hxx>
#include <IGESSolid_VertexList.hxx>
#include <Interface_Check.hxx>
#include <Interface_Protocol.hxx>
#include <Message.hxx>
#include <Message_Messenger.hxx>
#include <Message_Printer.hxx>
#include <Interface_EntityIterator.hxx>
#include <Interface_Graph.hxx>
#include <Transfer_TransientProcess.hxx>
#include <XSControl_TransferReader.hxx>
#include <XSControl_WorkSession.hxx>

#include <map>

namespace {

struct IgesContinuity {
  const char* const key = "read.iges.bspline.continuity";
  int saved;
  IgesContinuity() {
    IGESControl_Controller::Init();  // registers the statics
    saved = Interface_Static::IVal(key);
    Interface_Static::SetIVal(key, 0);
  }
  ~IgesContinuity() { Interface_Static::SetIVal(key, saved); }
};

// OCCT writes the number of loaded entities to the standard output, which belongs to the
// program (a worker process replies on it).
struct IgesQuiet {
  std::vector<std::pair<Handle(Message_Printer), Message_Gravity>> saved;
  IgesQuiet() {
    for (const Handle(Message_Printer)& printer : Message::DefaultMessenger()->Printers()) {
      saved.emplace_back(printer, printer->GetTraceLevel());
      printer->SetTraceLevel(static_cast<Message_Gravity>(Message_Fail + 1));
    }
  }
  ~IgesQuiet() {
    for (const auto& [printer, level] : saved) printer->SetTraceLevel(level);
  }
};

// The blob `Reader` in src/iges_import.rs decodes: 8-byte native integers and doubles.
struct IgesBlob {
  std::string bytes;
  template <class T>
  void put(const T value) {
    static_assert(sizeof(T) == 8);
    bytes.append(reinterpret_cast<const char*>(&value), sizeof(T));
  }
  void integer(const std::int64_t value) { put(value); }
  void text(const std::string& value) {
    integer(static_cast<std::int64_t>(value.size()));
    bytes += value;
  }
  void numbers(const std::vector<double>& values) {
    integer(static_cast<std::int64_t>(values.size() * sizeof(double)));
    for (const double v : values) put(v);
  }
};

int iges_level(const Handle(IGESData_IGESEntity)& entity) {
  if (entity->DefLevel() == IGESData_DefSeveral) {
    const Handle(IGESData_LevelListEntity) list = entity->LevelList();
    return list.IsNull() || list->NbLevelNumbers() < 1 ? 0 : list->LevelNumber(1);
  }
  return std::max(entity->Level(), 0);
}

// Annotation, finite elements and constructive solids: content a user would miss. The rest
// (colours, properties, views, definitions) holds no geometry.
bool iges_is_content(const int type) {
  return (type >= 100 && type < 300 && type != 124) || type == 430;
}

// What OCCT neither refuses on load nor checks in its transfer: a solid without an outer shell
// (a reference to another type), an index past the end of an edge or vertex list.
bool iges_refers_past_end(const Handle(IGESData_IGESEntity)& entity) {
  const auto vertex = [](const Handle(IGESSolid_VertexList)& list, const int index) {
    return !list.IsNull() && index >= 1 && index <= list->NbVertices();
  };
  if (const auto solid = Handle(IGESSolid_ManifoldSolid)::DownCast(entity); !solid.IsNull()) {
    return solid->Shell().IsNull();
  }
  if (const auto edges = Handle(IGESSolid_EdgeList)::DownCast(entity); !edges.IsNull()) {
    for (int i = 1; i <= edges->NbEdges(); ++i) {
      if (!vertex(edges->StartVertexList(i), edges->StartVertexIndex(i)) ||
          !vertex(edges->EndVertexList(i), edges->EndVertexIndex(i))) {
        return true;
      }
    }
  }
  if (const auto loop = Handle(IGESSolid_Loop)::DownCast(entity); !loop.IsNull()) {
    for (int i = 1; i <= loop->NbEdges(); ++i) {
      const int index = loop->ListIndex(i);
      const auto edges = Handle(IGESSolid_EdgeList)::DownCast(loop->Edge(i));
      const bool found = edges.IsNull()
                             ? vertex(Handle(IGESSolid_VertexList)::DownCast(loop->Edge(i)), index)
                             : index >= 1 && index <= edges->NbEdges();
      if (!found) return true;
    }
  }
  return false;
}

// Which entities refer to which, by number.
struct IgesReferences {
  std::vector<std::vector<int>> to;
  // The entities nothing refers to, and one for each closed path that is not below another.
  std::vector<int> roots;
  // Transferable: loaded without an error, and so is all that the entity refers to. OCCT's
  // transfer reads some references without a check, so one that is missing, or that leads
  // back to the entity itself, would end the process.
  std::vector<bool> sound;

  IgesReferences(const Handle(IGESData_IGESModel)& model,
                 const Handle(Interface_Protocol)& protocol)
      : to(model->NbEntities() + 1), sound(to.size()) {
    const Interface_Graph graph(model, protocol);
    std::vector<std::vector<int>> from(to.size());
    std::vector<std::size_t> open(to.size());
    std::vector<int> ready;
    for (int i = 1; i <= model->NbEntities(); ++i) {
      Interface_EntityIterator found = graph.Shareds(model->Entity(i));
      for (found.Start(); found.More(); found.Next()) {
        const int n = model->Number(found.Value());
        if (n < 1) continue;
        to[i].push_back(n);
        from[n].push_back(i);
      }
      open[i] = to[i].size();
      if (open[i] == 0) ready.push_back(i);
    }
    // From the entities without references upwards: one on a closed path is never reached.
    while (!ready.empty()) {
      const int i = ready.back();
      ready.pop_back();
      if (model->IsErrorEntity(i) || iges_refers_past_end(model->Entity(i))) continue;
      sound[i] = true;
      for (const int user : from[i]) {
        if (--open[user] == 0) ready.push_back(user);
      }
    }
    std::vector<bool> reached(to.size());
    for (const bool closed : {false, true}) {
      for (int i = 1; i <= model->NbEntities(); ++i) {
        if (reached[i] || (!closed && !from[i].empty())) continue;
        roots.push_back(i);
        std::vector<int> waiting{i};
        while (!waiting.empty()) {
          const int n = waiting.back();
          waiting.pop_back();
          if (reached[n]) continue;
          reached[n] = true;
          waiting.insert(waiting.end(), to[n].begin(), to[n].end());
        }
      }
    }
  }
};

struct IgesEntities {
  Handle(IGESData_IGESModel) model;
  Handle(XSControl_TransferReader) transfer;
  const IgesReferences& references;
  std::vector<Handle(IGESData_IGESEntity)> found;
  std::vector<Handle(IGESData_IGESEntity)> damaged;
  std::map<int, int> left_out;  // type, count
  std::set<int> seen;

  // A group gives its members one by one: each has its own level.
  void add(const Handle(IGESData_IGESEntity)& root) {
    std::vector<Handle(IGESData_IGESEntity)> waiting{root};
    while (!waiting.empty()) {
      const Handle(IGESData_IGESEntity) entity = waiting.back();
      waiting.pop_back();
      if (entity.IsNull() || !seen.insert(model->Number(entity)).second) continue;
      if (const auto group = Handle(IGESBasic_Group)::DownCast(entity); !group.IsNull()) {
        for (int i = group->NbEntities(); i >= 1; --i) waiting.push_back(group->Entity(i));
      } else if (transfer->Recognize(entity)) {
        (references.sound[model->Number(entity)] ? found : damaged).push_back(entity);
      } else if (iges_is_content(entity->TypeNumber())) {
        ++left_out[entity->TypeNumber()];
      }
    }
  }
};

// The edge's curve over its own range, in the edge's direction. False for a curve without an
// exact B-spline form.
bool iges_edge_record(const TopoDS_Edge& edge, const int index, std::vector<double>& records) {
  double first = 0., last = 0.;
  const Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, first, last);
  if (curve.IsNull() || iges_basis(curve)->IsKind(STANDARD_TYPE(Geom_OffsetCurve))) return false;
  const Handle(Geom_BSplineCurve) spline =
      GeomConvert::CurveToBSplineCurve(new Geom_TrimmedCurve(curve, first, last));
  if (edge.Orientation() == TopAbs_REVERSED) spline->Reverse();
  push_edge_curve_record(index, spline, records);
  return true;
}

// OCCT's reader leaves the distance of an offset curve in the unit of the file. In another
// unit an edge on one, or a surface swept from one, would come out wrong.
bool iges_has_offset_curve(const TopoDS_Shape& shape) {
  const auto offset = [](const Handle(Geom_Curve)& curve) {
    return !curve.IsNull() && iges_basis(curve)->IsKind(STANDARD_TYPE(Geom_OffsetCurve));
  };
  for (TopExp_Explorer it(shape, TopAbs_EDGE); it.More(); it.Next()) {
    double first = 0., last = 0.;
    if (offset(BRep_Tool::Curve(TopoDS::Edge(it.Current()), first, last))) return true;
  }
  for (TopExp_Explorer it(shape, TopAbs_FACE); it.More(); it.Next()) {
    const Handle(Geom_SweptSurface) swept = Handle(Geom_SweptSurface)::DownCast(
        iges_basis(BRep_Tool::Surface(TopoDS::Face(it.Current()))));
    if (!swept.IsNull() && offset(swept->BasisCurve())) return true;
  }
  return false;
}

struct IgesPieces {
  IgesBlob blob;
  std::int64_t count = 0;

  void head(const int kind, const int level, const int type, const int directory) {
    ++count;
    for (const int v : {kind, level, type, directory}) blob.integer(v);
  }

  // False when a curve of `shape` has no exact form.
  bool add(const TopoDS_Shape& shape, const int level, const int type, const int directory) {
    bool exact = true;
    for (const TopoDS_Shape& piece : iges_pieces(shape)) {
      if (piece.ShapeType() <= TopAbs_FACE) {
        const int kind = piece.ShapeType() == TopAbs_SOLID   ? 0
                         : piece.ShapeType() == TopAbs_SHELL ? 1
                                                             : 2;
        head(kind, level, type, directory);
        blob.text(serialize_shape(piece));
      } else if (piece.ShapeType() == TopAbs_VERTEX) {
        const gp_Pnt p = BRep_Tool::Pnt(TopoDS::Vertex(piece));
        head(4, level, type, directory);
        blob.numbers({p.X(), p.Y(), p.Z()});
      } else {
        exact = curves(piece, level, type, directory) && exact;
      }
    }
    return exact;
  }

  // A wire is one curve of segments head to tail; edges that do not chain stay apart.
  bool curves(const TopoDS_Shape& piece, const int level, const int type, const int directory) {
    std::vector<TopoDS_Edge> edges, chain;
    for (TopExp_Explorer it(piece, TopAbs_EDGE); it.More(); it.Next()) {
      const TopoDS_Edge edge = TopoDS::Edge(it.Current());
      if (!BRep_Tool::Degenerated(edge)) edges.push_back(edge);
    }
    if (piece.ShapeType() == TopAbs_WIRE) {
      for (BRepTools_WireExplorer it(TopoDS::Wire(piece)); it.More(); it.Next()) {
        if (!BRep_Tool::Degenerated(it.Current())) chain.push_back(it.Current());
      }
    }
    const bool chained = chain.size() == edges.size();
    std::vector<std::vector<double>> found(chained ? 1 : edges.size());
    for (std::size_t i = 0; i < edges.size(); ++i) {
      if (!iges_edge_record(chained ? chain[i] : edges[i], static_cast<int>(i) + 1,
                            found[chained ? 0 : i])) {
        return false;
      }
    }
    for (const std::vector<double>& records : found) {
      if (records.empty()) continue;
      head(3, level, type, directory);
      blob.numbers(records);
    }
    return true;
  }
};

std::string iges_import(const char* const path, const double wanted_mm) {
  const IgesContinuity continuity;
  const IgesQuiet quiet;
  IGESControl_Reader reader;
  if (reader.ReadFile(path) != IFSelect_RetDone) iges_refuse("it could not be read as IGES");
  const Handle(IGESData_IGESModel) model = reader.IGESModel();
  if (model.IsNull() || model->NbEntities() == 0) iges_refuse("it could not be read as IGES");
  IGESData_GlobalSection& header = model->ChangeGlobalSection();
  const int unit = header.UnitFlag();
  if (unit < 1 || unit > 11 || unit == 3) {
    iges_refuse("its length unit is not known: " +
                (header.UnitName().IsNull() ? "unit flag " + std::to_string(unit)
                                            : std::string(header.UnitName()->ToCString())));
  }
  const double file_mm = IGESData_BasicEditor::UnitFlagValue(unit);
  // The unit of the file under another rounding: no length is scaled.
  const bool same = !(wanted_mm > 0.) || std::abs(wanted_mm / file_mm - 1.) < 1e-12;
  const double unit_mm = same ? file_mm : wanted_mm;
  header.SetCascadeUnit(unit_mm);

  const IgesReferences references(model, reader.WS()->Protocol());
  IgesEntities entities{model, reader.WS()->TransferReader(), references, {}, {}, {}, {}};
  std::map<int, std::string> names;
  for (int i = 1; i <= model->NbEntities(); ++i) {
    const Handle(IGESData_IGESEntity) entity = model->Entity(i);
    if (const auto name = Handle(IGESAppli_LevelFunction)::DownCast(entity);
        !name.IsNull() && !name->FuncDescription().IsNull()) {
      names.emplace(iges_level(name), name->FuncDescription()->ToCString());
    }
  }
  for (const int i : references.roots) entities.add(model->Entity(i));

  IgesPieces pieces;
  std::map<int, int> failed;  // directory number, type
  const auto fail = [&](const Handle(IGESData_IGESEntity)& entity) {
    if (!entity.IsNull()) failed.emplace(2 * model->Number(entity) - 1, entity->TypeNumber());
  };
  for (const Handle(IGESData_IGESEntity)& entity : entities.damaged) fail(entity);
  for (const Handle(IGESData_IGESEntity)& entity : entities.found) {
    bool exact = false;
    try {
      reader.ClearShapes();
      if (reader.TransferEntity(entity) && reader.NbShapes() == 1 && !reader.Shape(1).IsNull() &&
          (same || !iges_has_offset_curve(reader.Shape(1)))) {
        IgesPieces own;
        exact = own.add(reader.Shape(1), iges_level(entity), entity->TypeNumber(),
                        2 * model->Number(entity) - 1);
        pieces.count += own.count;
        pieces.blob.bytes += own.blob.bytes;
      }
    } catch (const Standard_Failure&) {
      exact = false;
    }
    if (!exact) fail(entity);
  }
  // Parts an entity lost on the way.
  Interface_CheckIterator checks = entities.transfer->TransientProcess()->CheckList(true);
  for (checks.Start(); checks.More(); checks.Next()) {
    if (checks.Value()->HasFailed() && checks.Number() > 0) fail(model->Entity(checks.Number()));
  }

  IgesBlob out;
  out.integer(unit);
  out.put(unit_mm);
  out.put(header.Resolution() * file_mm / unit_mm);
  out.put(header.Scale());
  out.integer(static_cast<std::int64_t>(names.size()));
  for (const auto& [level, name] : names) {
    out.integer(level);
    out.text(name);
  }
  for (const std::map<int, int>& table : {entities.left_out, failed}) {
    out.integer(static_cast<std::int64_t>(table.size()));
    for (const auto& [key, value] : table) {
      out.integer(key);
      out.integer(value);
    }
  }
  out.integer(pieces.count);
  out.bytes += pieces.blob.bytes;
  return std::move(out.bytes);
}

}  // namespace

// Returns an owned blob (free with blob_free), or nullptr with *status set and the reason in
// `detail`. `unit_mm` 0 keeps the file's own unit.
extern "C" void* narwhal_occt_adapter_iges_import(const char* const path,
                                                  const double unit_mm,
                                                  char* const detail,
                                                  const std::size_t detail_capacity,
                                                  std::int32_t* const status) noexcept {
  *status = kUnexpectedFailure;
  detail[0] = '\0';
  try {
    std::lock_guard<std::mutex> guard(step_statics_lock());
    auto* blob = new NativeBlob{iges_import(path, unit_mm)};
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

// Test probe: OCCT's own setting for spline continuity, as it stands between calls.
extern "C" std::int32_t narwhal_occt_adapter_iges_continuity() noexcept {
  std::lock_guard<std::mutex> guard(step_statics_lock());
  IGESControl_Controller::Init();
  return Interface_Static::IVal("read.iges.bspline.continuity");
}
