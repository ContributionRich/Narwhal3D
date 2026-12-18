// Native STEP export (#234 A1): occt_backend.export_step without Python.
// STEPControl_AsIs keeps analytic faces (a cylinder stays CYLINDRICAL_SURFACE). The unit
// statics are process-global, so they are set and restored around every transfer.

#include <IFSelect_ReturnStatus.hxx>
#include <Interface_Static.hxx>
#include <STEPControl_StepModelType.hxx>
#include <NCollection_Sequence.hxx>
#include <STEPControl_Reader.hxx>
#include <TCollection_AsciiString.hxx>
#include <STEPControl_Writer.hxx>
#include <TopExp_Explorer.hxx>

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
