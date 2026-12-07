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
