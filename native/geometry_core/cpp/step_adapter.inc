// Native STEP export (#234 A1): occt_backend.export_step without Python.
// STEPControl_AsIs keeps analytic faces (a cylinder stays CYLINDRICAL_SURFACE). The unit
// statics are process-global, so they are set and restored around every transfer.

#include <IFSelect_ReturnStatus.hxx>
#include <Interface_Static.hxx>
#include <STEPControl_StepModelType.hxx>
#include <STEPControl_Writer.hxx>

#include <mutex>

namespace {

struct NativeBlob {
  std::string bytes;
};

std::mutex& step_statics_lock() {
  static std::mutex lock;
  return lock;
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
        *status = kPolicyRefused;  // OCCT does not know this unit
        return nullptr;
      }
    }
    if (writer.Transfer(shape, STEPControl_AsIs) != IFSelect_RetDone) {
      *status = kKernelFailure;
      return nullptr;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    if (writer.WriteStream(stream) != IFSelect_RetDone || !stream.good()) {
      *status = kKernelFailure;
      return nullptr;
    }
    auto* blob = new NativeBlob{stream.str()};
    if (blob->bytes.empty()) {
      delete blob;
      *status = kKernelFailure;
      return nullptr;
    }
    *status = kOk;
    return blob;
  } catch (const Standard_Failure&) {
    *status = kKernelFailure;
  } catch (const std::invalid_argument&) {
    *status = kMalformedBrep;
  } catch (...) {
    *status = kUnexpectedFailure;
  }
  return nullptr;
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

// Native STEP import (native host): STEP bytes -> one exact BinTools shape per top-level
// item, the numbers converted to `unit` (xstep.cascade.unit, restored afterwards). A root
// compound is split into its direct children, so each solid/shell/face group of the file
// becomes its own object. Blob: u32 count, then per shape u32 length + BinTools bytes.
#include <STEPControl_Reader.hxx>
#include <TopoDS_Compound.hxx>
#include <TopoDS_Iterator.hxx>
#include <sstream>
extern "C" void* narwhal_occt_adapter_step_import(const std::uint8_t* const input,
                                                  const std::size_t length,
                                                  const char* const unit,
                                                  std::int32_t* const status) noexcept {
  if (status == nullptr) return nullptr;
  if (input == nullptr || length == 0 || unit == nullptr) {
    *status = kInvalidArgument;
    return nullptr;
  }
  try {
    std::lock_guard<std::mutex> guard(step_statics_lock());
    STEPControl_Reader reader;
    const char* key = "xstep.cascade.unit";
    const char* value = Interface_Static::CVal(key);
    const std::string saved = value == nullptr ? "" : value;
    struct Restore {
      const char* key;
      const std::string& saved;
      ~Restore() { Interface_Static::SetCVal(key, saved.c_str()); }
    } restore{key, saved};
    if (!Interface_Static::SetCVal(key, unit)) {
      *status = kPolicyRefused;
      return nullptr;
    }
    std::istringstream stream(std::string(reinterpret_cast<const char*>(input), length),
                              std::ios::in | std::ios::binary);
    if (reader.ReadStream("import.step", stream) != IFSelect_RetDone) {
      *status = kMalformedBrep;
      return nullptr;
    }
    reader.TransferRoots();
    std::vector<TopoDS_Shape> shapes;
    for (int i = 1; i <= reader.NbShapes(); ++i) {
      const TopoDS_Shape root = reader.Shape(i);
      if (root.IsNull()) continue;
      if (root.ShapeType() == TopAbs_COMPOUND) {
        for (TopoDS_Iterator it(root); it.More(); it.Next()) shapes.push_back(it.Value());
      } else {
        shapes.push_back(root);
      }
    }
    if (shapes.empty()) {
      *status = kKernelFailure;
      return nullptr;
    }
    auto* blob = new NativeBlob{};
    auto put32 = [&](std::uint32_t v) { blob->bytes.append(reinterpret_cast<const char*>(&v), 4); };
    put32(static_cast<std::uint32_t>(shapes.size()));
    for (const TopoDS_Shape& s : shapes) {
      const std::string bytes = serialize_shape(s);
      put32(static_cast<std::uint32_t>(bytes.size()));
      blob->bytes += bytes;
    }
    *status = kOk;
    return blob;
  } catch (const Standard_Failure&) {
    *status = kKernelFailure;
  } catch (...) {
    *status = kUnexpectedFailure;
  }
  return nullptr;
}

// Several exact shapes as one compound (so one STEP file holds every exported object).
// Input: u32 count, then per shape u32 length + BinTools bytes. Blob: the compound's BinTools.
extern "C" void* narwhal_occt_adapter_compound(const std::uint8_t* const input,
                                               const std::size_t length,
                                               std::int32_t* const status) noexcept {
  if (status == nullptr) return nullptr;
  if (input == nullptr || length < 4) {
    *status = kInvalidArgument;
    return nullptr;
  }
  try {
    std::size_t at = 0;
    auto get32 = [&]() {
      if (length - at < 4) throw std::invalid_argument("truncated shape list");
      std::uint32_t v; std::memcpy(&v, input + at, 4); at += 4; return v;
    };
    const std::uint32_t count = get32();
    if (count == 0) throw std::invalid_argument("empty shape list");
    TopoDS_Compound compound;
    BRep_Builder builder;
    builder.MakeCompound(compound);
    for (std::uint32_t i = 0; i < count; ++i) {
      const std::uint32_t n = get32();
      if (n == 0 || length - at < n) throw std::invalid_argument("truncated shape list");
      builder.Add(compound, deserialize_shape(input + at, n));
      at += n;
    }
    if (at != length) throw std::invalid_argument("trailing bytes in the shape list");
    *status = kOk;
    return new NativeBlob{serialize_shape(compound)};
  } catch (const std::invalid_argument&) {
    *status = kMalformedBrep;
  } catch (const Standard_Failure&) {
    *status = kKernelFailure;
  } catch (...) {
    *status = kUnexpectedFailure;
  }
  return nullptr;
}
