// Native STEP export (#234 A1): occt_backend.export_step without Python.
// STEPControl_AsIs keeps analytic faces (a cylinder stays CYLINDRICAL_SURFACE). The unit
// statics are process-global, so they are set and restored around every transfer.

#include <BRep_Builder.hxx>
#include <BRepClass3d_SolidClassifier.hxx>
#include <BRepCheck_Shell.hxx>
#include <IFSelect_ReturnStatus.hxx>
#include <Interface_Static.hxx>
#include <STEPControl_StepModelType.hxx>
#include <NCollection_Sequence.hxx>
#include <STEPControl_Reader.hxx>
#include <TCollection_AsciiString.hxx>
#include <STEPControl_Writer.hxx>
#include <TopExp_Explorer.hxx>
#include <TopoDS_Compound.hxx>

#include <cstring>
#include <limits>
#include <mutex>

namespace {

struct NativeBlob {
  std::string bytes;
};

std::mutex& step_statics_lock() {
  static std::mutex lock;
  return lock;
}

bool adapter_span_wraps(const void* const ptr, const std::size_t bytes) noexcept {
  if (bytes == 0) return false;
  if (ptr == nullptr) return true;
  const auto start = reinterpret_cast<std::uintptr_t>(ptr);
  return bytes > std::numeric_limits<std::uintptr_t>::max() - start;
}

bool adapter_spans_overlap(const void* const a,
                           const std::size_t a_len,
                           const void* const b,
                           const std::size_t b_len) noexcept {
  if (a_len == 0 || b_len == 0) return false;
  const auto a_start = reinterpret_cast<std::uintptr_t>(a);
  const auto b_start = reinterpret_cast<std::uintptr_t>(b);
  if (adapter_span_wraps(a, a_len) || adapter_span_wraps(b, b_len)) return true;
  return a_start < b_start + b_len && b_start < a_start + a_len;
}

// Shared STEP writer under the existing process-global unit-static lock/restore.
std::int32_t export_shape_step_bytes(const TopoDS_Shape& shape,
                                     const char* const unit,
                                     std::string& out_bytes) noexcept {
  try {
    std::lock_guard<std::mutex> guard(step_statics_lock());
    STEPControl_Writer writer;  // registers the unit statics
    const char* keys[] = {"xstep.cascade.unit", "write.step.unit"};
    std::string saved[2];
    for (int i = 0; i < 2; ++i) {
      const char* value = Interface_Static::CVal(keys[i]);
      saved[i] = value == nullptr ? "" : value;
    }
    struct Restore {
      const char** keys;
      std::string* saved;
      ~Restore() {
        for (int i = 0; i < 2; ++i) Interface_Static::SetCVal(keys[i], saved[i].c_str());
      }
    } restore{keys, saved};
    for (const char* key : keys) {
      if (!Interface_Static::SetCVal(key, unit)) {
        return kPolicyRefused;  // OCCT does not know this unit
      }
    }
    if (writer.Transfer(shape, STEPControl_AsIs) != IFSelect_RetDone) {
      return kKernelFailure;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    if (writer.WriteStream(stream) != IFSelect_RetDone || !stream.good()) {
      return kKernelFailure;
    }
    out_bytes = stream.str();
    if (out_bytes.empty()) {
      return kKernelFailure;
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (const std::invalid_argument&) {
    return kMalformedBrep;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

}  // namespace

extern "C" const std::uint8_t* narwhal_occt_adapter_blob_data(const void* const blob) noexcept {
  return blob == nullptr
             ? nullptr
             : reinterpret_cast<const std::uint8_t*>(static_cast<const NativeBlob*>(blob)->bytes.data());
}

extern "C" std::size_t narwhal_occt_adapter_blob_size(const void* const blob) noexcept {
  return blob == nullptr ? 0 : static_cast<const NativeBlob*>(blob)->bytes.size();
}

extern "C" void narwhal_occt_adapter_blob_free(void* const blob) noexcept {
  delete static_cast<NativeBlob*>(blob);
}

// Returns an owned blob (free with blob_free) or nullptr with *status set.
extern "C" void* narwhal_occt_adapter_step_export(const std::uint8_t* const input,
                                                  const std::size_t length,
                                                  const char* const unit,
                                                  std::int32_t* const status) noexcept {
  if (status == nullptr) return nullptr;
  if (input == nullptr || length == 0 || unit == nullptr) {
    *status = kInvalidArgument;
    return nullptr;
  }
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(input, length);
  } catch (...) {
    *status = kMalformedBrep;
    return nullptr;
  }
  std::string bytes;
  const std::int32_t export_status = export_shape_step_bytes(shape, unit, bytes);
  if (export_status != kOk) {
    *status = export_status;
    return nullptr;
  }
  try {
    auto* blob = new NativeBlob{std::move(bytes)};
    *status = kOk;
    return blob;
  } catch (...) {
    *status = kUnexpectedFailure;
    return nullptr;
  }
}

// Additive exact compound STEP export wrapper (#677): deserializes `count` exact
// BinTools inputs, composes a TopoDS_Compound (or passes a single shape directly,
// matching occt_backend.compound), and writes STEPControl_AsIs bytes into caller storage.
// Two-pass contract: validates all pointers/spans/overlaps before touching *required;
// returns kBufferTooSmall (1) without touching output when capacity < *required, or
// kOk (0) after copying.
extern "C" std::int32_t narwhal_occt_adapter_step_compound_export_v1(
    const std::uint8_t* const* const inputs,
    const std::size_t* const lengths,
    const std::size_t count,
    const char* const unit,
    std::uint8_t* const output,
    const std::size_t capacity,
    std::size_t* const required) noexcept {
  if (required == nullptr || adapter_span_wraps(required, sizeof(std::size_t))) {
    return kInvalidArgument;
  }
  if (capacity != 0 && (output == nullptr || adapter_span_wraps(output, capacity))) {
    return kInvalidArgument;
  }
  if (inputs == nullptr || lengths == nullptr || count == 0 || unit == nullptr) {
    return kInvalidArgument;
  }
  constexpr std::size_t kMaxStepBatchItems = 65536;
  constexpr std::size_t kMaxStepOutputBytes = 512ULL * 1024ULL * 1024ULL;
  if (count > kMaxStepBatchItems) {
    return kLimitExceeded;
  }
  if (count > std::numeric_limits<std::size_t>::max() / sizeof(const std::uint8_t*) ||
      count > std::numeric_limits<std::size_t>::max() / sizeof(std::size_t)) {
    return kLimitExceeded;
  }
  const std::size_t inputs_bytes = count * sizeof(const std::uint8_t*);
  const std::size_t lengths_bytes = count * sizeof(std::size_t);
  if (adapter_span_wraps(inputs, inputs_bytes) || adapter_span_wraps(lengths, lengths_bytes)) {
    return kInvalidArgument;
  }
  if (adapter_spans_overlap(required, sizeof(std::size_t), inputs, inputs_bytes) ||
      adapter_spans_overlap(required, sizeof(std::size_t), lengths, lengths_bytes)) {
    return kInvalidArgument;
  }
  if (capacity != 0 &&
      (adapter_spans_overlap(output, capacity, required, sizeof(std::size_t)) ||
       adapter_spans_overlap(output, capacity, inputs, inputs_bytes) ||
       adapter_spans_overlap(output, capacity, lengths, lengths_bytes))) {
    return kInvalidArgument;
  }
  const std::size_t unit_bytes = std::strlen(unit) + 1;
  if (adapter_span_wraps(unit, unit_bytes) ||
      adapter_spans_overlap(required, sizeof(std::size_t), unit, unit_bytes) ||
      (capacity != 0 && adapter_spans_overlap(output, capacity, unit, unit_bytes))) {
    return kInvalidArgument;
  }
  for (std::size_t i = 0; i < count; ++i) {
    if (inputs[i] == nullptr || lengths[i] == 0 || adapter_span_wraps(inputs[i], lengths[i])) {
      return kInvalidArgument;
    }
    if (lengths[i] > kMaxStepOutputBytes) {
      return kLimitExceeded;
    }
    if (adapter_spans_overlap(required, sizeof(std::size_t), inputs[i], lengths[i]) ||
        (capacity != 0 && adapter_spans_overlap(output, capacity, inputs[i], lengths[i]))) {
      return kInvalidArgument;
    }
  }
  TopoDS_Shape shape;
  try {
    if (count == 1) {
      shape = deserialize_shape(inputs[0], lengths[0]);
    } else {
      TopoDS_Compound compound;
      BRep_Builder builder;
      builder.MakeCompound(compound);
      for (std::size_t i = 0; i < count; ++i) {
        builder.Add(compound, deserialize_shape(inputs[i], lengths[i]));
      }
      shape = compound;
    }
  } catch (...) {
    return kMalformedBrep;
  }
  std::string bytes;
  const std::int32_t export_status = export_shape_step_bytes(shape, unit, bytes);
  if (export_status != kOk) {
    return export_status;
  }
  if (bytes.size() > kMaxStepOutputBytes) {
    return kLimitExceeded;
  }
  return copy_serialized(bytes, output, capacity, required);
}

// Test probe: the current value of a STEP unit static in THIS library's OCCT instance
// (Python's OCP may load a different OCCT copy, so it cannot observe these statics).
extern "C" std::int32_t narwhal_occt_adapter_step_unit_static(const std::uint32_t which,
                                                              char* const out,
                                                              const std::size_t capacity) noexcept {
  if (out == nullptr || capacity == 0 || which > 1) return kInvalidArgument;
  try {
    std::lock_guard<std::mutex> guard(step_statics_lock());
    STEPControl_Writer writer;
    const char* value = Interface_Static::CVal(which == 0 ? "xstep.cascade.unit" : "write.step.unit");
    const std::string text = value == nullptr ? "" : value;
    if (text.size() + 1 > capacity) return kLimitExceeded;
    std::memcpy(out, text.c_str(), text.size() + 1);
    return kOk;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Native STEP import: occt_backend.import_step without Python. Reads `path` converting its
// length unit into `unit` (xstep.cascade.unit, restored afterwards) and returns an owned blob:
// the file's length-unit names each ending in '\n', a NUL, then the top-level pieces, each
// {kind byte (0 solid, 1 shell outside a solid, 2 face outside a shell, 3 edge outside a
// face), u64 little-endian length, BinTools bytes}. nullptr with *status on failure:
// kPolicyRefused for a unit OCCT does not know, kKernelFailure when the reader fails.
extern "C" void* narwhal_occt_adapter_step_import(const char* const path,
                                                  const char* const unit,
                                                  std::int32_t* const status) noexcept {
  if (status == nullptr) return nullptr;
  if (path == nullptr || unit == nullptr) {
    *status = kInvalidArgument;
    return nullptr;
  }
  try {
    TopoDS_Shape shape;
    std::string units;
    {
      std::lock_guard<std::mutex> guard(step_statics_lock());
      STEPControl_Reader reader;  // registers the unit statics
      const char* key = "xstep.cascade.unit";
      const char* current = Interface_Static::CVal(key);
      const std::string saved = current == nullptr ? "" : current;
      struct Restore {
        const char* key;
        const std::string& saved;
        ~Restore() { Interface_Static::SetCVal(key, saved.empty() ? "MM" : saved.c_str()); }
      } restore{key, saved};
      if (!Interface_Static::SetCVal(key, unit)) {
        *status = kPolicyRefused;
        return nullptr;
      }
      if (reader.ReadFile(path) != IFSelect_RetDone) {
        *status = kKernelFailure;
        return nullptr;
      }
      NCollection_Sequence<TCollection_AsciiString> lengths, angles, solid_angles;
      reader.FileUnits(lengths, angles, solid_angles);
      for (int i = 1; i <= lengths.Length(); ++i) {
        units += lengths.Value(i).ToCString();
        units += '\n';
      }
      reader.TransferRoots();
      shape = reader.OneShape();
    }
    std::string out = units;
    out.push_back('\0');
    auto piece = [&](const std::uint8_t kind, const TopoDS_Shape& part) {
      const std::string bytes = serialize_shape(part);
      out.push_back(static_cast<char>(kind));
      std::uint64_t size = bytes.size();
      for (int b = 0; b < 8; ++b) out.push_back(static_cast<char>((size >> (8 * b)) & 0xFF));
      out += bytes;
    };
    if (!shape.IsNull()) {
      for (TopExp_Explorer e(shape, TopAbs_SOLID); e.More(); e.Next()) piece(0, e.Current());
      for (TopExp_Explorer e(shape, TopAbs_SHELL, TopAbs_SOLID); e.More(); e.Next()) piece(1, e.Current());
      for (TopExp_Explorer e(shape, TopAbs_FACE, TopAbs_SHELL); e.More(); e.Next()) piece(2, e.Current());
      for (TopExp_Explorer e(shape, TopAbs_EDGE, TopAbs_FACE); e.More(); e.Next()) piece(3, e.Current());
    }
    auto* blob = new NativeBlob{std::move(out)};
    *status = kOk;
    return blob;
  } catch (const Standard_Failure&) {
    *status = kKernelFailure;
  } catch (...) {
    *status = kUnexpectedFailure;
  }
  return nullptr;
}

// STEP regression oracle. Inspect the actual writer/reader output, without
// reconstructing surfaces, using producer reports, or matching STEP entity order.
namespace {
struct StepWitnessFailure { int code; };
void step_require(bool ok, int code) { if (!ok) throw StepWitnessFailure{code}; }
struct StepSplineWitness {
  std::vector<int> signature;
  std::vector<double> basis, poles;
  std::vector<int> edges;
};
struct StepShapeWitness {
  std::vector<StepSplineWitness> faces, edges;
};
StepShapeWitness step_splines(const TopoDS_Shape& shape) {
  ShapeMap faces, edges;
  map_shapes(shape, TopAbs_FACE, faces);
  map_shapes(shape, TopAbs_EDGE, edges);
  StepShapeWitness data;
  for (int i = 1; i <= faces.Extent(); ++i) {
    const auto face = TopoDS::Face(faces.FindKey(i));
    const auto s = Handle(Geom_BSplineSurface)::DownCast(BRep_Tool::Surface(face));
    step_require(!s.IsNull(), 4);
    StepSplineWitness f;
    f.signature = {s->UDegree(), s->VDegree(), s->NbUPoles(), s->NbVPoles(),
                   s->IsUPeriodic(), s->IsVPeriodic(), s->NbUKnots(), s->NbVKnots()};
    for (int k = 1; k <= s->NbUKnots(); ++k) {
      f.signature.push_back(s->UMultiplicity(k)); f.basis.push_back(s->UKnot(k));
    }
    for (int k = 1; k <= s->NbVKnots(); ++k) {
      f.signature.push_back(s->VMultiplicity(k)); f.basis.push_back(s->VKnot(k));
    }
    for (int u = 1; u <= s->NbUPoles(); ++u) for (int v = 1; v <= s->NbVPoles(); ++v) {
      f.basis.push_back(s->Weight(u,v));
      const auto p = s->Pole(u,v); f.poles.insert(f.poles.end(), {p.X(),p.Y(),p.Z()});
    }
    double u0,u1,v0,v1;
    BRepTools::UVBounds(face,u0,u1,v0,v1);
    f.basis.insert(f.basis.end(), {u0,u1,v0,v1});
    ShapeMap incident;
    map_shapes(face, TopAbs_EDGE, incident);
    for (int j = 1; j <= incident.Extent(); ++j) {
      const int k = edges.FindIndex(incident.FindKey(j));
      step_require(k > 0, 8);
      f.edges.push_back(k-1);
    }
    data.faces.push_back(std::move(f));
  }
  for (int i = 1; i <= edges.Extent(); ++i) {
    const BRepAdaptor_Curve adaptor(TopoDS::Edge(edges.FindKey(i)));
    const auto s = adaptor.BSpline();
    step_require(!s.IsNull(), 4);
    StepSplineWitness e;
    e.signature = {s->Degree(),s->NbPoles(),s->IsPeriodic(),s->NbKnots()};
    for (int k = 1; k <= s->NbKnots(); ++k) {
      e.signature.push_back(s->Multiplicity(k)); e.basis.push_back(s->Knot(k));
    }
    for (int j = 1; j <= s->NbPoles(); ++j) {
      e.basis.push_back(s->Weight(j));
      const auto p = s->Pole(j); e.poles.insert(e.poles.end(), {p.X(),p.Y(),p.Z()});
    }
    e.basis.insert(e.basis.end(), {adaptor.FirstParameter(),adaptor.LastParameter()});
    data.edges.push_back(std::move(e));
  }
  return data;
}

double step_error(const std::vector<double>& a, const std::vector<double>& b, double factor) {
  step_require(a.size() == b.size(), 4);
  double worst = 0.;
  for (std::size_t i = 0; i < a.size(); ++i) {
    const double error = std::abs(a[i]*factor-b[i]);
    step_require(std::isfinite(error), 4);
    worst = std::max(worst, error);
  }
  return worst;
}

std::vector<int> step_match(const std::vector<StepSplineWitness>& before,
                            const std::vector<StepSplineWitness>& after, double factor,
                            int pole_code, double& poles, double& basis) {
  step_require(before.size() == after.size(), 4);
  std::vector<int> mapping;
  std::vector<bool> used(after.size());
  for (const auto& source : before) {
    int best = -1;
    double error = std::numeric_limits<double>::infinity();
    for (std::size_t j = 0; j < after.size(); ++j) {
      if (used[j] || source.signature != after[j].signature) continue;
      const double candidate = step_error(source.poles, after[j].poles, factor);
      if (candidate < error) { best = static_cast<int>(j); error = candidate; }
    }
    step_require(best >= 0, 4);
    poles = std::max(poles, error);
    step_require(error < 2e-8, pole_code);
    basis = std::max(basis, step_error(source.basis, after[best].basis, 1.));
    step_require(basis < 2e-11, 7);
    used[best] = true;
    mapping.push_back(best);
  }
  return mapping;
}

std::vector<double> step_bounds(const TopoDS_Shape& shape) {
  Bnd_Box box;
  BRepBndLib::AddOptimal(shape, box, false, false);
  const auto lo = box.CornerMin(), hi = box.CornerMax();
  return {lo.X(),lo.Y(),lo.Z(),hi.X(),hi.Y(),hi.Z()};
}
void step_topology(const TopoDS_Shape& shape) {
  step_require(BRepCheck_Analyzer(shape).IsValid() && BRepAlgoAPI_Check(shape,true,true).IsValid(), 1);
  ShapeMap solids, shells, faces, edges;
  map_shapes(shape, TopAbs_SOLID, solids); map_shapes(shape, TopAbs_SHELL, shells);
  map_shapes(shape, TopAbs_FACE, faces); map_shapes(shape, TopAbs_EDGE, edges);
  step_require(solids.Extent() == 1 && shells.Extent() == 1 &&
      BRepCheck_Shell(TopoDS::Shell(shells.FindKey(1))).Closed() == BRepCheck_NoError, 1);
  BRepClass3d_SolidClassifier classifier(shape);
  classifier.PerformInfinitePoint(1e-7);
  step_require(classifier.State() == TopAbs_OUT && faces.Extent() == 6 && edges.Extent() == 12, 1);
  for (int i = 1; i <= faces.Extent(); ++i) {
    const auto face = TopoDS::Face(faces.FindKey(i));
    ShapeMap wires, incident;
    map_shapes(face, TopAbs_WIRE, wires); map_shapes(face, TopAbs_EDGE, incident);
    step_require(wires.Extent() == 1 && incident.Extent() == 4 &&
        BRepAdaptor_Surface(face).GetType() == GeomAbs_BSplineSurface, 1);
  }
}
}

extern "C" int narwhal_occt_adapter_step_witness(
    const std::uint8_t* source, std::size_t ns, const std::uint8_t* actual,
    std::size_t na, double factor, std::uint32_t mode, double* report) noexcept {
  try {
    std::fill_n(report, 15, 0.);
    const auto b = deserialize_shape(actual, na);
    if (mode != 1) step_topology(b);
    if (mode == 2) return 0;
    const auto a = deserialize_shape(source, ns);
    if (mode == 0) {
      const auto bbox = step_bounds(b);
      report[7] = step_error(step_bounds(a),bbox,factor);
      step_require(report[7] < 2e-8+(factor+1)*1e-7, 2);
      const gp_Pnt anchor(13*factor,-4*factor,2*factor);
      double distance = std::numeric_limits<double>::infinity();
      for (TopExp_Explorer it(b,TopAbs_VERTEX); it.More(); it.Next())
        distance = std::min(distance, anchor.Distance(BRep_Tool::Pnt(TopoDS::Vertex(it.Current()))));
      step_require(distance < 2e-8, 3);
      std::copy(bbox.begin(),bbox.end(),report+9);
    }
    const auto before = step_splines(a), after = step_splines(b);
    const auto faces = step_match(before.faces,after.faces,factor,5,report[0],report[2]);
    const auto edges = step_match(before.edges,after.edges,factor,6,report[1],report[2]);
    for (std::size_t i = 0; i < faces.size(); ++i) {
      std::vector<int> x, y = after.faces[faces[i]].edges;
      for (const int e : before.faces[i].edges) x.push_back(edges.at(e));
      std::sort(x.begin(),x.end()); std::sort(y.begin(),y.end());
      step_require(x == y, 8);
    }
    report[3] = static_cast<double>(faces.size()); report[4] = static_cast<double>(edges.size());
    if (mode == 1) return 0;
    GProp_GProps pa,pb;
    BRepGProp::VolumeProperties(a,pa,1e-13); BRepGProp::VolumeProperties(b,pb,1e-13);
    report[5] = pb.Mass();
    step_require(pa.Mass() > 0. && pb.Mass() > 0., 9);
    report[6] = std::abs(pb.Mass()/(pa.Mass()*factor*factor*factor)-1.);
    step_require(report[6] < 2e-10, 9);
    const auto ca = pa.CentreOfMass(), cb = pb.CentreOfMass();
    report[8] = step_error({ca.X(),ca.Y(),ca.Z()},{cb.X(),cb.Y(),cb.Z()},factor);
    step_require(report[8] < 2e-8, 10);
    return 0;
  } catch (const StepWitnessFailure& error) { return error.code;
  } catch (...) { return -1; }
}
