// Unavoidable openNURBS virtual archive/SDK glue, shared with the CPython shim.
#include "opennurbs.h"
#include "opennurbs_extensions.h"
#include "observer_abi.h"
#include <algorithm>
#include <array>
#include <chrono>
#include <cerrno>
#include <cstring>
#include <memory>
#include <stdexcept>
#include <vector>
#include <unistd.h>
#include <sys/stat.h>
#include <fcntl.h>
#include <mutex>
#include <cstdio>
namespace { thread_local char sdk_error[512] = {}; }
extern "C" const char* nwo_sdk_error() noexcept { return sdk_error; }
#define NARWHAL_OBSERVER_NATIVE
#include "observer.cpp"
extern "C" int32_t nwo_sdk(const NwoRequest* request, const void* hash,
    int (*sink)(void*, const unsigned char*, size_t), void* context) noexcept {
    sdk_error[0] = 0;
    try {
        static std::once_flag started;
        std::call_once(started, [] { ON::Begin(); });
        std::unique_ptr<ONX_Model> owned;
        const ONX_Model* model = nullptr;
        if (request->kind == 1) {
            owned = std::make_unique<ONX_Model>();
            ON_Read3dmBufferArchive archive(request->len, request->data, false, 0, 0);
            if (!owned->Read(archive) || owned->m_3dm_file_byte_count != request->len
                || archive.BadCRCCount() != 0) return -4;
            model = owned.get();
        } else if (request->kind == 2) {
            // Trusted in-process SDK caller only: not an untrusted wire address.
            model = static_cast<const ONX_Model*>(request->data);
        } else return -2;
        CompactBudget budget(request->milliseconds);
        budget.cancel = request->cancel;
        budget.cancel_context = request->cancel_context;
        auto output = compact_model(*model, *static_cast<const RuntimeHashV1*>(hash), budget);
        return sink(context, output.data(), output.size()) == 0 ? 0 : -5;
    } catch (const std::exception& error) {
        std::snprintf(sdk_error, sizeof(sdk_error), "%s", error.what());
        return -4;
    } catch (...) {
        std::snprintf(sdk_error, sizeof(sdk_error), "unknown compact observation failure");
        return -4;
    }
}
// Deterministic qualification fixture, exact SDK geometry; no Python producer.
extern "C" int nwo_fixture(int (*sink)(void*, const unsigned char*, size_t), void* context) noexcept {
    try {
        ON::Begin();
        ONX_Model model;
        ON_Cylinder cylinder(ON_Circle(ON_Plane::World_xy, 2.0), 5.0);
        std::unique_ptr<ON_Brep> brep(ON_BrepCylinder(cylinder, true, true));
        ON_3dmObjectAttributes attributes;
        attributes.m_uuid = ON_UuidFromString("11111111-2222-3333-4444-555555555555");
        attributes.m_name = L"Exact cylinder";
        if (!brep || model.AddModelGeometryComponent(brep.get(), &attributes, false).IsEmpty()) return -1;
        ON_Write3dmBufferArchive archive(0, 0, 80, ON::Version());
        if (!model.Write(archive, 8)) return -1;
        return sink(context, static_cast<const unsigned char*>(archive.Buffer()), archive.SizeOfArchive());
    } catch (...) { return -1; }
}
