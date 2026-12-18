// Native STEP export (#234 A1): occt_backend.export_step without Python.
// STEPControl_AsIs keeps analytic faces (a cylinder stays CYLINDRICAL_SURFACE). The unit
// statics are process-global, so they are set and restored around every transfer.

#include <BRep_Builder.hxx>
#include <IFSelect_ReturnStatus.hxx>
#include <Interface_Static.hxx>
#include <STEPControl_StepModelType.hxx>
#include <STEPControl_Writer.hxx>
#include <TopoDS_Compound.hxx>

#include <mutex>

#if defined(_WIN32)
#define NARWHAL_STEP_ADAPTER_EXPORT __declspec(dllexport)
#elif defined(__GNUC__) || defined(__clang__)
#define NARWHAL_STEP_ADAPTER_EXPORT __attribute__((visibility("default")))
#else
#define NARWHAL_STEP_ADAPTER_EXPORT
#endif

namespace {

struct NativeBlob {
  std::string bytes;
};

std::mutex& step_statics_lock() {
  static std::mutex lock;
  return lock;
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
// Two-pass contract: sets *required; returns kBufferTooSmall (1) without touching output
// when capacity < *required, or kOk (0) after copying.
extern "C" NARWHAL_STEP_ADAPTER_EXPORT std::int32_t narwhal_occt_adapter_step_compound_export_v1(
    const std::uint8_t* const* const inputs,
    const std::size_t* const lengths,
    const std::size_t count,
    const char* const unit,
    std::uint8_t* const output,
    const std::size_t capacity,
    std::size_t* const required) noexcept {
  if (required == nullptr) return kInvalidArgument;
  if (capacity != 0 && output == nullptr) {
    return kInvalidArgument;
  }
  if (output != nullptr && capacity != 0) {
    const auto out_start = reinterpret_cast<std::uintptr_t>(output);
    const auto req_start = reinterpret_cast<std::uintptr_t>(required);
    const std::size_t req_size = sizeof(std::size_t);
    if (capacity <= std::numeric_limits<std::uintptr_t>::max() - out_start &&
        req_size <= std::numeric_limits<std::uintptr_t>::max() - req_start &&
        out_start < req_start + req_size &&
        req_start < out_start + capacity) {
      return kInvalidArgument;
    }
  }
  *required = 0;
  if (inputs == nullptr || lengths == nullptr || count == 0 || unit == nullptr) {
    return kInvalidArgument;
  }
  constexpr std::size_t kMaxStepBatchItems = 65536;
  constexpr std::size_t kMaxStepOutputBytes = 512ULL * 1024ULL * 1024ULL;
  if (count > kMaxStepBatchItems) {
    return kLimitExceeded;
  }
  for (std::size_t i = 0; i < count; ++i) {
    if (inputs[i] == nullptr || lengths[i] == 0) {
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
