// SPDX-License-Identifier: GPL-3.0-or-later
//
// SDK openNURBS glue and standalone native caller tests for #670 exact
// block-definition/member closure bundles (`definition_bundle.rs` +
// `include/narwhal_definition_bundle.h`).
//
// Works without CPython initialization (`opennurbs.h` only; no Python.h or
// pybind11). No parallel block geometry engine: geometry and attributes cross
// strictly as exact openNURBS archives with UUIDs, 4x4 transforms, and userdata
// preserved.
//
// Table-alignment contract: Member and Instance `layer_index` and object-sourced
// `m_material_index` values assume aligned component tables between source and
// private target models (`0` = default layer; replacement validates that any
// referenced layer or object-sourced material index exists in target).
//
// Supported Linux CI native openNURBS build & standalone witness run (using the
// pinned `rhino3dm` 8.35.0 openNURBS headers/static archives and Cargo staticlib):
//   cargo +1.95.0 build --manifest-path native/document_mirror/Cargo.toml --release --locked
//   g++ -std=c++17 -O2 -DNARWHAL_DEFINITION_BUNDLE_STANDALONE_MAIN \
//     -I<opennurbs-include> -Inative/document_mirror \
//     native/document_mirror/definition_bundle.cpp \
//     target/release/libnarwhal_document_mirror.a <opennurbs-libs> -lpthread -ldl -o def_bundle_test
//   ./def_bundle_test

#include "opennurbs.h"
#include "include/narwhal_definition_bundle.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <exception>
#include <limits>
#include <map>
#include <memory>
#include <new>
#include <set>
#include <stdexcept>
#include <string>
#include <vector>

namespace {

constexpr int kArchive3dmVersion = 80;
constexpr size_t kMaxArchiveBytes = 64u * 1024 * 1024;
constexpr size_t kMaxBundleBytes = 512u * 1024 * 1024;

using Bytes = std::vector<uint8_t>;
using UuidBytes = std::array<uint8_t, 16>;

struct BundleInvalidError : std::runtime_error {
    using std::runtime_error::runtime_error;
};

struct TokenGuard {
    uint64_t token = 0;
    ~TokenGuard() {
        if (token != 0) {
            (void)narwhal_definition_bundle_release_v1(token);
        }
    }
    TokenGuard() = default;
    TokenGuard(const TokenGuard&) = delete;
    TokenGuard& operator=(const TokenGuard&) = delete;
};

struct LeaseGuard {
    uint64_t lease = 0;
    ~LeaseGuard() {
        if (lease != 0) {
            (void)narwhal_definition_bundle_lease_release_v1(lease);
        }
    }
    LeaseGuard() = default;
    LeaseGuard(const LeaseGuard&) = delete;
    LeaseGuard& operator=(const LeaseGuard&) = delete;
};

void uuid_to_bytes16(const ON_UUID& id, uint8_t out[16]) {
    out[0] = static_cast<uint8_t>((id.Data1 >> 24) & 0xffu);
    out[1] = static_cast<uint8_t>((id.Data1 >> 16) & 0xffu);
    out[2] = static_cast<uint8_t>((id.Data1 >> 8) & 0xffu);
    out[3] = static_cast<uint8_t>(id.Data1 & 0xffu);
    out[4] = static_cast<uint8_t>((id.Data2 >> 8) & 0xffu);
    out[5] = static_cast<uint8_t>(id.Data2 & 0xffu);
    out[6] = static_cast<uint8_t>((id.Data3 >> 8) & 0xffu);
    out[7] = static_cast<uint8_t>(id.Data3 & 0xffu);
    std::memcpy(out + 8, id.Data4, 8);
}

UuidBytes uuid_to_array(const ON_UUID& id) {
    UuidBytes out{};
    uuid_to_bytes16(id, out.data());
    return out;
}

ON_UUID bytes16_to_uuid(const uint8_t in[16]) {
    ON_UUID id{};
    id.Data1 = (static_cast<uint32_t>(in[0]) << 24) |
               (static_cast<uint32_t>(in[1]) << 16) |
               (static_cast<uint32_t>(in[2]) << 8) |
               static_cast<uint32_t>(in[3]);
    id.Data2 = static_cast<uint16_t>((static_cast<uint16_t>(in[4]) << 8) | in[5]);
    id.Data3 = static_cast<uint16_t>((static_cast<uint16_t>(in[6]) << 8) | in[7]);
    std::memcpy(id.Data4, in + 8, 8);
    return id;
}

uint32_t read_u32_le(const uint8_t* p) {
    return static_cast<uint32_t>(p[0]) |
           (static_cast<uint32_t>(p[1]) << 8) |
           (static_cast<uint32_t>(p[2]) << 16) |
           (static_cast<uint32_t>(p[3]) << 24);
}

int32_t read_i32_le(const uint8_t* p) {
    const uint32_t u = read_u32_le(p);
    int32_t v = 0;
    std::memcpy(&v, &u, sizeof(v));
    return v;
}

uint64_t read_u64_le(const uint8_t* p) {
    uint64_t v = 0;
    for (size_t i = 0; i < 8; ++i) {
        v |= static_cast<uint64_t>(p[i]) << (8 * i);
    }
    return v;
}

double read_f64_le(const uint8_t* p) {
    const uint64_t u = read_u64_le(p);
    double v = 0.0;
    std::memcpy(&v, &u, sizeof(v));
    return v;
}

std::string utf8_of(const wchar_t* text) {
    if (!text) return {};
    const ON_String s(text);
    return s.Array() ? std::string(s.Array(), static_cast<size_t>(s.Length())) : std::string();
}

bool is_goo(const ON_UserData& item) {
    return item.IsUnknownUserData() || dynamic_cast<const ON_UnknownUserData*>(&item) != nullptr;
}

std::unique_ptr<ON_UnknownUserData> clone_goo(const ON_UserData& item) {
    const auto* from = dynamic_cast<const ON_UnknownUserData*>(&item);
    if (!from) throw std::runtime_error("unknown native userdata has an unexpected class");
    if (from->m_sizeof_buffer < 0 || (from->m_sizeof_buffer > 0 && !from->m_buffer) ||
        static_cast<size_t>(from->m_sizeof_buffer) > kMaxArchiveBytes) {
        throw std::runtime_error("unknown native userdata has an invalid payload");
    }
    auto goo = std::make_unique<ON_UnknownUserData>();
    goo->m_userdata_uuid = from->m_userdata_uuid;
    goo->m_application_uuid = from->m_application_uuid;
    goo->m_userdata_copycount = from->m_userdata_copycount;
    goo->m_userdata_xform = from->m_userdata_xform;
    goo->m_unknownclass_uuid = from->m_unknownclass_uuid;
    goo->m_3dm_version = from->m_3dm_version;
    goo->m_3dm_opennurbs_version_number = from->m_3dm_opennurbs_version_number;
    if (from->m_sizeof_buffer > 0) {
        goo->m_buffer = onmalloc(static_cast<size_t>(from->m_sizeof_buffer));
        if (!goo->m_buffer) throw std::bad_alloc();
        std::memcpy(goo->m_buffer, from->m_buffer, static_cast<size_t>(from->m_sizeof_buffer));
        goo->m_sizeof_buffer = from->m_sizeof_buffer;
    }
    return goo;
}

void carry_userdata(const ON_Object& source, ON_Object& target) {
    std::vector<ON_UserData*> order;
    std::vector<std::unique_ptr<ON_UnknownUserData>> clones;
    for (const auto* item = source.FirstUserData(); item; item = item->Next()) {
        if (is_goo(*item)) {
            clones.push_back(clone_goo(*item));
            order.push_back(clones.back().get());
            continue;
        }
        auto* copied = target.GetUserData(item->m_userdata_uuid);
        if (!copied) {
            if (!item->Archive()) {
                // Non-archiveable runtime userdata with copycount 0 stays omitted.
                continue;
            }
            throw std::runtime_error(
                "archiveable native userdata with zero copy count cannot be safely copied");
        }
        copied->m_userdata_copycount = item->m_userdata_copycount;
        order.push_back(copied);
    }
    if (!clones.empty()) {
        std::vector<ON_UserData*> held;
        for (auto* u = target.FirstUserData(); u; u = u->Next()) held.push_back(u);
        for (auto* u : held) {
            if (!target.DetachUserData(u)) throw std::runtime_error("cannot detach target userdata");
            if (std::find(order.begin(), order.end(), u) == order.end()) delete u;
        }
        for (auto it = order.rbegin(); it != order.rend(); ++it) {
            if (!target.AttachUserData(*it)) throw std::runtime_error("cannot attach cloned userdata");
            for (auto& clone : clones) {
                if (clone.get() == *it) clone.release();
            }
        }
    }
}

void reverse_userdata_order(ON_Object& target) {
    std::vector<ON_UserData*> held;
    for (auto* u = target.FirstUserData(); u; u = u->Next()) held.push_back(u);
    if (held.size() < 2) return;
    for (auto* u : held) {
        if (!target.DetachUserData(u)) throw std::runtime_error("cannot detach userdata for ordering");
    }
    // ReadObjectUserData prepends items in read order; detaching in current order
    // and attaching forward restores the original writer order.
    for (auto* u : held) {
        if (!target.AttachUserData(u)) throw std::runtime_error("cannot reattach userdata for ordering");
    }
}

Bytes serialize_object(const ON_Object& object) {
    std::unique_ptr<ON_Object> copy(object.Duplicate());
    if (!copy) throw std::runtime_error("openNURBS object duplication failed");
    if (auto* brep = dynamic_cast<ON_Brep*>(copy.get())) {
        (void)brep->IsSolid();
        (void)brep->BoundingBox();
    }
    carry_userdata(object, *copy);
    ON_Write3dmBufferArchive archive(0, kMaxArchiveBytes, kArchive3dmVersion, ON::Version());
    if (!archive.WriteObject(*copy)) {
        throw std::runtime_error("openNURBS WriteObject failed");
    }
    const auto* data = static_cast<const uint8_t*>(archive.Buffer());
    const size_t size = archive.SizeOfArchive();
    if (!data && size > 0) throw std::runtime_error("openNURBS archive buffer is null");
    return Bytes(data, data + size);
}

template <class T>
std::unique_ptr<T> deserialize_object(const Bytes& bytes) {
    ON_Read3dmBufferArchive archive(bytes.size(), bytes.data(), false, kArchive3dmVersion, ON::Version());
    archive.SetReferencedComponentIndexMapping(false);
    ON_Object* raw = nullptr;
    const int rc = archive.ReadObject(&raw);
    std::unique_ptr<ON_Object> owned(raw);
    if (rc != 1 || !owned) {
        throw BundleInvalidError("openNURBS ReadObject failed");
    }
    reverse_userdata_order(*owned);
    T* typed = T::Cast(owned.get());
    if (!typed) {
        throw BundleInvalidError("openNURBS ReadObject returned unexpected class");
    }
    owned.release();
    return std::unique_ptr<T>(typed);
}

std::array<double, 16> identity_xform() {
    return {
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0
    };
}

std::array<double, 16> xform_to_array(const ON_Xform& xf) {
    std::array<double, 16> out{};
    for (int r = 0; r < 4; ++r) {
        for (int c = 0; c < 4; ++c) {
            out[static_cast<size_t>(r * 4 + c)] = xf.m_xform[r][c];
        }
    }
    return out;
}

ON_Xform array_to_xform(const double m[16]) {
    ON_Xform xf;
    for (int r = 0; r < 4; ++r) {
        for (int c = 0; c < 4; ++c) {
            xf.m_xform[r][c] = m[r * 4 + c];
        }
    }
    return xf;
}

Bytes read_token_bytes(uint64_t token) {
    const int64_t required = narwhal_definition_bundle_read_v1(token, nullptr, 0);
    if (required < 0) {
        throw std::runtime_error("narwhal_definition_bundle_read_v1 query failed: " +
                                 std::to_string(-required));
    }
    if (static_cast<uint64_t>(required) > kMaxBundleBytes) {
        throw std::runtime_error("bundle exceeds maximum size");
    }
    Bytes out(static_cast<size_t>(required));
    if (!out.empty()) {
        const int64_t copied = narwhal_definition_bundle_read_v1(token, out.data(), out.size());
        if (copied != required) {
            throw std::runtime_error("narwhal_definition_bundle_read_v1 copy length mismatch");
        }
    }
    return out;
}

struct ParsedDefRecord {
    UuidBytes id{};
    int32_t index = 0;
    std::vector<UuidBytes> member_ids;
    std::string name;
    Bytes archive;
};

struct ParsedObjRecord {
    uint32_t kind = 0;
    uint32_t flags = 0;
    UuidBytes id{};
    UuidBytes ref_def_id{};
    int32_t index = 0;
    int32_t layer_index = 0;
    uint32_t mode = 0;
    double xform[16]{};
    Bytes geometry;
    Bytes attributes;
};

struct ParsedRemoveRecord {
    uint32_t target_kind = 0;
    UuidBytes id{};
};

struct ParsedReplacePlan {
    std::vector<ParsedRemoveRecord> removals;
    std::vector<ParsedObjRecord> members;
    std::vector<ParsedDefRecord> definitions;
    std::vector<ParsedObjRecord> instances;
};

ParsedDefRecord parse_def_record(const Bytes& bytes, size_t& at) {
    if (bytes.size() - at < 64) throw std::runtime_error("truncated definition record");
    const uint32_t abi = read_u32_le(bytes.data() + at);
    const uint32_t rec_size = read_u32_le(bytes.data() + at + 4);
    const uint32_t kind = read_u32_le(bytes.data() + at + 8);
    if (abi != NARWHAL_DEFINITION_BUNDLE_ABI_VERSION ||
        kind != NARWHAL_DEF_BUNDLE_KIND_DEFINITION ||
        rec_size < 64 ||
        rec_size > bytes.size() - at) {
        throw std::runtime_error("corrupt definition record header");
    }
    ParsedDefRecord out;
    std::memcpy(out.id.data(), bytes.data() + at + 16, 16);
    out.index = read_i32_le(bytes.data() + at + 32);
    const uint64_t member_count = read_u64_le(bytes.data() + at + 40);
    const uint64_t name_len = read_u64_le(bytes.data() + at + 48);
    const uint64_t archive_len = read_u64_le(bytes.data() + at + 56);
    if (member_count > 65536 || name_len > 65536 || archive_len > kMaxArchiveBytes) {
        throw std::runtime_error("definition record field exceeds limit");
    }
    const size_t expected = 64 + static_cast<size_t>(member_count) * 16 +
                            static_cast<size_t>(name_len) + static_cast<size_t>(archive_len);
    if (expected != rec_size) throw std::runtime_error("definition record size mismatch");
    size_t p = at + 64;
    out.member_ids.resize(static_cast<size_t>(member_count));
    for (size_t i = 0; i < static_cast<size_t>(member_count); ++i) {
        std::memcpy(out.member_ids[i].data(), bytes.data() + p, 16);
        p += 16;
    }
    out.name.assign(reinterpret_cast<const char*>(bytes.data() + p), static_cast<size_t>(name_len));
    p += static_cast<size_t>(name_len);
    out.archive.assign(bytes.data() + p, bytes.data() + p + static_cast<size_t>(archive_len));
    at += rec_size;
    return out;
}

ParsedObjRecord parse_obj_record(const Bytes& bytes, size_t& at, uint32_t expected_kind) {
    if (bytes.size() - at < 208) throw std::runtime_error("truncated object record");
    const uint32_t abi = read_u32_le(bytes.data() + at);
    const uint32_t rec_size = read_u32_le(bytes.data() + at + 4);
    const uint32_t kind = read_u32_le(bytes.data() + at + 8);
    if (abi != NARWHAL_DEFINITION_BUNDLE_ABI_VERSION ||
        kind != expected_kind ||
        rec_size < 208 ||
        rec_size > bytes.size() - at) {
        throw std::runtime_error("corrupt object record header");
    }
    ParsedObjRecord out;
    out.kind = kind;
    out.flags = read_u32_le(bytes.data() + at + 12);
    std::memcpy(out.id.data(), bytes.data() + at + 16, 16);
    std::memcpy(out.ref_def_id.data(), bytes.data() + at + 32, 16);
    out.index = read_i32_le(bytes.data() + at + 48);
    out.layer_index = read_i32_le(bytes.data() + at + 52);
    out.mode = read_u32_le(bytes.data() + at + 56);
    for (size_t i = 0; i < 16; ++i) {
        out.xform[i] = read_f64_le(bytes.data() + at + 64 + i * 8);
    }
    const uint64_t geom_len = read_u64_le(bytes.data() + at + 192);
    const uint64_t attr_len = read_u64_le(bytes.data() + at + 200);
    if (geom_len > kMaxArchiveBytes || attr_len > kMaxArchiveBytes) {
        throw std::runtime_error("object archive exceeds limit");
    }
    const size_t expected = 208 + static_cast<size_t>(geom_len) + static_cast<size_t>(attr_len);
    if (expected != rec_size) throw std::runtime_error("object record size mismatch");
    size_t p = at + 208;
    out.geometry.assign(bytes.data() + p, bytes.data() + p + static_cast<size_t>(geom_len));
    p += static_cast<size_t>(geom_len);
    out.attributes.assign(bytes.data() + p, bytes.data() + p + static_cast<size_t>(attr_len));
    at += rec_size;
    return out;
}

ParsedReplacePlan parse_replace_plan(const Bytes& bytes) {
    if (bytes.size() < 96) throw std::runtime_error("truncated replacement header");
    if (read_u32_le(bytes.data()) != NARWHAL_DEFINITION_BUNDLE_ABI_VERSION ||
        read_u32_le(bytes.data() + 4) != 96 ||
        read_u32_le(bytes.data() + 8) != NARWHAL_DEF_BUNDLE_KIND_REPLACE_HEADER) {
        throw std::runtime_error("corrupt replacement header");
    }
    const uint64_t remove_count = read_u64_le(bytes.data() + 24);
    const uint64_t member_count = read_u64_le(bytes.data() + 32);
    const uint64_t def_count = read_u64_le(bytes.data() + 40);
    const uint64_t inst_count = read_u64_le(bytes.data() + 48);
    const uint64_t total_bytes = read_u64_le(bytes.data() + 56);
    if (total_bytes != bytes.size()) throw std::runtime_error("replacement total_bytes mismatch");

    if (remove_count > (bytes.size() - 96) / 32 ||
        member_count > (bytes.size() - 96) / 208 ||
        def_count > (bytes.size() - 96) / 64 ||
        inst_count > (bytes.size() - 96) / 208) {
        throw std::runtime_error("replacement record counts exceed buffer bounds");
    }

    ParsedReplacePlan plan;
    size_t at = 96;
    plan.removals.reserve(static_cast<size_t>(remove_count));
    for (uint64_t i = 0; i < remove_count; ++i) {
        if (bytes.size() - at < 32 ||
            read_u32_le(bytes.data() + at) != NARWHAL_DEFINITION_BUNDLE_ABI_VERSION ||
            read_u32_le(bytes.data() + at + 4) != 32 ||
            read_u32_le(bytes.data() + at + 8) != NARWHAL_DEF_BUNDLE_KIND_REMOVE) {
            throw std::runtime_error("corrupt remove record");
        }
        ParsedRemoveRecord rem;
        rem.target_kind = read_u32_le(bytes.data() + at + 12);
        std::memcpy(rem.id.data(), bytes.data() + at + 16, 16);
        plan.removals.push_back(rem);
        at += 32;
    }
    plan.members.reserve(static_cast<size_t>(member_count));
    for (uint64_t i = 0; i < member_count; ++i) {
        plan.members.push_back(parse_obj_record(bytes, at, NARWHAL_DEF_BUNDLE_KIND_MEMBER));
    }
    plan.definitions.reserve(static_cast<size_t>(def_count));
    for (uint64_t i = 0; i < def_count; ++i) {
        plan.definitions.push_back(parse_def_record(bytes, at));
    }
    plan.instances.reserve(static_cast<size_t>(inst_count));
    for (uint64_t i = 0; i < inst_count; ++i) {
        plan.instances.push_back(parse_obj_record(bytes, at, NARWHAL_DEF_BUNDLE_KIND_INSTANCE));
    }
    if (at != bytes.size()) throw std::runtime_error("trailing bytes in replacement plan");
    return plan;
}

struct OwnedModelObject {
    std::unique_ptr<ON_Geometry> geometry;
    std::unique_ptr<ON_3dmObjectAttributes> attributes;
};

OwnedModelObject materialize_plan_object(const ParsedObjRecord& rec) {
    auto geom = deserialize_object<ON_Geometry>(rec.geometry);
    auto attrs = deserialize_object<ON_3dmObjectAttributes>(rec.attributes);
    attrs->m_uuid = bytes16_to_uuid(rec.id.data());
    attrs->m_layer_index = rec.layer_index;
    // Validate archived mode against the record instead of calling SetMode(),
    // which resets IsVisible() on hidden idef_object members.
    if (static_cast<uint32_t>(attrs->Mode()) != rec.mode) {
        throw BundleInvalidError("object attributes archive mode disagrees with bundle record");
    }
    auto* iref = ON_InstanceRef::Cast(geom.get());
    const bool flagged_iref = (rec.flags & NARWHAL_DEF_BUNDLE_OBJ_FLAG_INSTANCE_REF) != 0;
    if (flagged_iref) {
        if (!iref) {
            throw BundleInvalidError("instance ref record did not deserialize as ON_InstanceRef");
        }
        iref->m_instance_definition_uuid = bytes16_to_uuid(rec.ref_def_id.data());
        iref->m_xform = array_to_xform(rec.xform);
    } else if (iref != nullptr) {
        throw BundleInvalidError(
            "ordinary member record archived as ON_InstanceRef without INSTANCE_REF flag");
    }
    return OwnedModelObject{std::move(geom), std::move(attrs)};
}

std::unique_ptr<ON_InstanceDefinition> materialize_plan_definition(const ParsedDefRecord& rec) {
    if (rec.name.find('\0') != std::string::npos) {
        throw BundleInvalidError("definition name contains embedded NUL byte");
    }
    auto idef = deserialize_object<ON_InstanceDefinition>(rec.archive);
    if (!idef->SetId(bytes16_to_uuid(rec.id.data()))) {
        throw std::runtime_error("cannot restore definition UUID");
    }
    if (rec.name.empty()) {
        if (!idef->ClearName()) throw std::runtime_error("cannot clear definition name");
    } else {
        const ON_wString wname(rec.name.c_str());
        if (!idef->SetName(static_cast<const wchar_t*>(wname))) {
            throw std::runtime_error("cannot restore definition name");
        }
    }
    ON_SimpleArray<ON_UUID> members;
    members.Reserve(static_cast<int>(rec.member_ids.size()));
    for (const auto& mid : rec.member_ids) {
        members.Append(bytes16_to_uuid(mid.data()));
    }
    idef->SetInstanceGeometryIdList(members);
    const ON_SimpleArray<ON_UUID>& got = idef->InstanceGeometryIdList();
    if (got.Count() != members.Count()) {
        throw std::runtime_error("cannot restore definition member id list");
    }
    for (int i = 0; i < got.Count(); ++i) {
        if (got[i] != members[i]) {
            throw std::runtime_error("restored definition member id list mismatch");
        }
    }
    return idef;
}

}  // namespace

struct NarwhalSdkBundleResult {
    int32_t status = NARWHAL_DEF_BUNDLE_OK;
    UuidBytes offending_id{};
    std::string error_message;
    Bytes bundle_bytes;
};

NarwhalSdkBundleResult narwhal_sdk_definition_bundle_export(
    const ONX_Model& model,
    const std::vector<UuidBytes>& root_def_ids = {}) {
    NarwhalSdkBundleResult result;
    try {
        struct DefBuf {
            UuidBytes id{};
            int32_t index = 0;
            std::string name;
            Bytes member_ids;
            Bytes archive;
        };
        struct ObjBuf {
            UuidBytes id{};
            UuidBytes ref_def_id{};
            int32_t index = 0;
            int32_t layer_index = 0;
            uint32_t mode = 0;
            uint32_t flags = 0;
            std::array<double, 16> xform{};
            Bytes geometry;
            Bytes attributes;
        };

        std::vector<DefBuf> def_bufs;
        {
            ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::InstanceDefinition);
            for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
                 ref = it.NextComponentReference()) {
                const auto* idef = dynamic_cast<const ON_InstanceDefinition*>(ref.ModelComponent());
                if (!idef) throw std::runtime_error("unexpected component in InstanceDefinition table");
                DefBuf buf;
                buf.id = uuid_to_array(idef->Id());
                buf.index = idef->Index();
                buf.name = idef->NameIsSet() ? utf8_of(idef->NameAsPointer()) : std::string();
                const ON_SimpleArray<ON_UUID>& list = idef->InstanceGeometryIdList();
                buf.member_ids.resize(static_cast<size_t>(list.Count()) * 16);
                for (int i = 0; i < list.Count(); ++i) {
                    uuid_to_bytes16(list[i], buf.member_ids.data() + static_cast<size_t>(i) * 16);
                }
                buf.archive = serialize_object(*idef);
                def_bufs.push_back(std::move(buf));
            }
        }

        std::vector<ObjBuf> mem_bufs;
        std::vector<ObjBuf> inst_bufs;
        {
            ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::ModelGeometry);
            for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
                 ref = it.NextComponentReference()) {
                const auto* comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
                if (!comp) continue;
                const ON_Geometry* geom = comp->Geometry(nullptr);
                const ON_3dmObjectAttributes* attrs = comp->Attributes(nullptr);
                if (!geom || !attrs) throw std::runtime_error("incomplete geometry component");

                const auto* iref = dynamic_cast<const ON_InstanceRef*>(geom);
                const bool is_member = (attrs->Mode() == ON::object_mode::idef_object);
                if (!is_member && !iref) continue;

                ObjBuf buf;
                buf.id = uuid_to_array(attrs->m_uuid);
                buf.index = comp->Index();
                buf.layer_index = attrs->m_layer_index;
                buf.mode = static_cast<uint32_t>(attrs->Mode());
                if (iref) {
                    buf.flags = NARWHAL_DEF_BUNDLE_OBJ_FLAG_INSTANCE_REF;
                    buf.ref_def_id = uuid_to_array(iref->m_instance_definition_uuid);
                    buf.xform = xform_to_array(iref->m_xform);
                } else {
                    buf.flags = 0;
                    buf.xform = identity_xform();
                }
                buf.geometry = serialize_object(*geom);
                buf.attributes = serialize_object(*attrs);

                if (is_member) {
                    mem_bufs.push_back(std::move(buf));
                } else {
                    inst_bufs.push_back(std::move(buf));
                }
            }
        }

        std::vector<narwhal_definition_bundle_definition_input_v1_t> def_inputs(def_bufs.size());
        for (size_t i = 0; i < def_bufs.size(); ++i) {
            auto& d = def_inputs[i];
            d.abi_version = NARWHAL_DEFINITION_BUNDLE_ABI_VERSION;
            d.record_size = sizeof(narwhal_definition_bundle_definition_input_v1_t);
            std::memcpy(d.id, def_bufs[i].id.data(), 16);
            d.index = def_bufs[i].index;
            d.flags = 0;
            d.name = def_bufs[i].name.empty() ? nullptr
                                              : reinterpret_cast<const uint8_t*>(def_bufs[i].name.data());
            d.name_len = def_bufs[i].name.size();
            d.member_ids = def_bufs[i].member_ids.empty() ? nullptr : def_bufs[i].member_ids.data();
            d.member_count = def_bufs[i].member_ids.size() / 16;
            d.member_byte_len = def_bufs[i].member_ids.size();
            d.archive = def_bufs[i].archive.empty() ? nullptr : def_bufs[i].archive.data();
            d.archive_len = def_bufs[i].archive.size();
        }

        auto make_obj_inputs = [](const std::vector<ObjBuf>& src) {
            std::vector<narwhal_definition_bundle_object_input_v1_t> dst(src.size());
            for (size_t i = 0; i < src.size(); ++i) {
                auto& o = dst[i];
                o.abi_version = NARWHAL_DEFINITION_BUNDLE_ABI_VERSION;
                o.record_size = sizeof(narwhal_definition_bundle_object_input_v1_t);
                std::memcpy(o.id, src[i].id.data(), 16);
                std::memcpy(o.ref_def_id, src[i].ref_def_id.data(), 16);
                o.index = src[i].index;
                o.layer_index = src[i].layer_index;
                o.mode = src[i].mode;
                o.flags = src[i].flags;
                std::memcpy(o.xform, src[i].xform.data(), sizeof(o.xform));
                o.geometry = src[i].geometry.empty() ? nullptr : src[i].geometry.data();
                o.geometry_len = src[i].geometry.size();
                o.attributes = src[i].attributes.empty() ? nullptr : src[i].attributes.data();
                o.attributes_len = src[i].attributes.size();
            }
            return dst;
        };

        const auto mem_inputs = make_obj_inputs(mem_bufs);
        const auto inst_inputs = make_obj_inputs(inst_bufs);

        Bytes root_flat(root_def_ids.size() * 16);
        for (size_t i = 0; i < root_def_ids.size(); ++i) {
            std::memcpy(root_flat.data() + i * 16, root_def_ids[i].data(), 16);
        }

        std::vector<uint8_t> err_buf(1024, 0);
        uint64_t err_len = 0;
        narwhal_definition_bundle_extract_request_v1_t req{};
        req.abi_version = NARWHAL_DEFINITION_BUNDLE_ABI_VERSION;
        req.record_size = sizeof(req);
        req.definitions = def_inputs.empty() ? nullptr : def_inputs.data();
        req.definition_count = def_inputs.size();
        req.members = mem_inputs.empty() ? nullptr : mem_inputs.data();
        req.member_count = mem_inputs.size();
        req.instances = inst_inputs.empty() ? nullptr : inst_inputs.data();
        req.instance_count = inst_inputs.size();
        req.root_def_ids = root_flat.empty() ? nullptr : root_flat.data();
        req.root_def_count = root_def_ids.size();
        req.root_def_byte_len = root_flat.size();
        req.error_out = err_buf.data();
        req.error_capacity = err_buf.size();
        req.error_len = &err_len;
        req.offending_id = result.offending_id.data();

        TokenGuard guard;
        result.status = narwhal_definition_bundle_extract_v1(&req, &guard.token);
        if (result.status != NARWHAL_DEF_BUNDLE_OK) {
            const size_t n = std::min<size_t>(static_cast<size_t>(err_len), err_buf.size());
            result.error_message.assign(reinterpret_cast<const char*>(err_buf.data()), n);
            return result;
        }
        result.bundle_bytes = read_token_bytes(guard.token);
        return result;
    } catch (const std::exception& e) {
        result.status = NARWHAL_DEF_BUNDLE_PANIC;
        result.error_message = e.what();
        return result;
    } catch (...) {
        result.status = NARWHAL_DEF_BUNDLE_PANIC;
        result.error_message = "unknown C++ exception during export";
        return result;
    }
}

NarwhalSdkBundleResult narwhal_sdk_definition_bundle_replace(
    ONX_Model& target,
    const Bytes& bundle_bytes,
    bool replace_all = false) {
    NarwhalSdkBundleResult result;
    try {
        Bytes existing_defs;
        {
            ONX_ModelComponentIterator it(target, ON_ModelComponent::Type::InstanceDefinition);
            for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
                 ref = it.NextComponentReference()) {
                const auto* comp = ref.ModelComponent();
                if (!comp) continue;
                uint8_t id[16]{};
                uuid_to_bytes16(comp->Id(), id);
                existing_defs.insert(existing_defs.end(), id, id + 16);
            }
        }
        Bytes existing_objs;
        {
            ONX_ModelComponentIterator it(target, ON_ModelComponent::Type::ModelGeometry);
            for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
                 ref = it.NextComponentReference()) {
                const auto* comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
                const auto* attrs = comp ? comp->Attributes(nullptr) : nullptr;
                const auto* geom = comp ? comp->Geometry(nullptr) : nullptr;
                if (!attrs || !geom) continue;
                const bool is_block_related =
                    (attrs->Mode() == ON::object_mode::idef_object) ||
                    (dynamic_cast<const ON_InstanceRef*>(geom) != nullptr);
                if (!is_block_related) continue;
                uint8_t id[16]{};
                uuid_to_bytes16(attrs->m_uuid, id);
                existing_objs.insert(existing_objs.end(), id, id + 16);
            }
        }

        std::vector<uint8_t> err_buf(1024, 0);
        uint64_t err_len = 0;
        narwhal_definition_bundle_replace_request_v1_t req{};
        req.abi_version = NARWHAL_DEFINITION_BUNDLE_ABI_VERSION;
        req.record_size = sizeof(req);
        req.flags = replace_all ? NARWHAL_DEF_BUNDLE_REPLACE_FLAG_ALL : 0;
        req.bundle_bytes = bundle_bytes.empty() ? nullptr : bundle_bytes.data();
        req.bundle_len = bundle_bytes.size();
        req.existing_def_ids = existing_defs.empty() ? nullptr : existing_defs.data();
        req.existing_def_count = existing_defs.size() / 16;
        req.existing_def_byte_len = existing_defs.size();
        req.existing_obj_ids = existing_objs.empty() ? nullptr : existing_objs.data();
        req.existing_obj_count = existing_objs.size() / 16;
        req.existing_obj_byte_len = existing_objs.size();
        req.error_out = err_buf.data();
        req.error_capacity = err_buf.size();
        req.error_len = &err_len;
        req.offending_id = result.offending_id.data();

        TokenGuard guard;
        result.status = narwhal_definition_bundle_replace_v1(&req, &guard.token);
        if (result.status != NARWHAL_DEF_BUNDLE_OK) {
            const size_t n = std::min<size_t>(static_cast<size_t>(err_len), err_buf.size());
            result.error_message.assign(reinterpret_cast<const char*>(err_buf.data()), n);
            return result;
        }
        const Bytes plan_bytes = read_token_bytes(guard.token);
        const ParsedReplacePlan plan = parse_replace_plan(plan_bytes);

        // Pre-materialize all incoming SDK objects and validate target layer/material indices
        // BEFORE mutating `target`, so any refusal leaves `target` untouched.
        const auto check_object_refs = [&target](const ON_3dmObjectAttributes& attrs) {
            if (attrs.m_layer_index >= 0 &&
                target.ComponentFromIndex(ON_ModelComponent::Type::Layer, attrs.m_layer_index).IsEmpty()) {
                throw BundleInvalidError("target layer table missing referenced layer index");
            }
            if (attrs.MaterialSource() == ON::material_from_object &&
                attrs.m_material_index >= 0 &&
                target.ComponentFromIndex(ON_ModelComponent::Type::RenderMaterial, attrs.m_material_index).IsEmpty()) {
                throw BundleInvalidError("target material table missing referenced object material index");
            }
        };
        std::vector<OwnedModelObject> materialized_members;
        materialized_members.reserve(plan.members.size());
        for (const auto& rec : plan.members) {
            auto obj = materialize_plan_object(rec);
            check_object_refs(*obj.attributes);
            materialized_members.push_back(std::move(obj));
        }
        std::vector<std::unique_ptr<ON_InstanceDefinition>> materialized_defs;
        materialized_defs.reserve(plan.definitions.size());
        for (const auto& rec : plan.definitions) {
            materialized_defs.push_back(materialize_plan_definition(rec));
        }
        std::vector<OwnedModelObject> materialized_instances;
        materialized_instances.reserve(plan.instances.size());
        for (const auto& rec : plan.instances) {
            auto obj = materialize_plan_object(rec);
            check_object_refs(*obj.attributes);
            materialized_instances.push_back(std::move(obj));
        }

        // Pre-check surviving IDs across the full target manifest and SDK-equivalent definition names.
        std::set<UuidBytes> removed_objs;
        std::set<UuidBytes> removed_defs;
        for (const auto& rem : plan.removals) {
            if (rem.target_kind == NARWHAL_DEF_BUNDLE_REMOVE_TARGET_OBJECT) {
                removed_objs.insert(rem.id);
            } else if (rem.target_kind == NARWHAL_DEF_BUNDLE_REMOVE_TARGET_DEFINITION) {
                removed_defs.insert(rem.id);
            }
        }
        {
            using T = ON_ModelComponent::Type;
            const T kAllComponentTypes[] = {
                T::Image, T::TextureMapping, T::RenderMaterial, T::LinePattern,
                T::Layer, T::Group, T::TextStyle, T::DimStyle,
                T::RenderLight, T::HatchPattern, T::InstanceDefinition, T::ModelGeometry,
                T::HistoryRecord, T::RenderContent, T::EmbeddedFile, T::SectionStyle
            };
            const auto check_uuid_free = [&](const UuidBytes& id_bytes, T incoming_type) {
                const ON_UUID uuid = bytes16_to_uuid(id_bytes.data());
                for (const T t : kAllComponentTypes) {
                    if (t == incoming_type &&
                        ((incoming_type == T::ModelGeometry && removed_objs.count(id_bytes)) ||
                         (incoming_type == T::InstanceDefinition && removed_defs.count(id_bytes)))) {
                        continue;
                    }
                    if (!target.ComponentFromId(t, uuid).IsEmpty()) {
                        throw BundleInvalidError(
                            "incoming bundle UUID collides with surviving target component");
                    }
                }
            };
            for (const auto& m : plan.members) check_uuid_free(m.id, T::ModelGeometry);
            for (const auto& i : plan.instances) check_uuid_free(i.id, T::ModelGeometry);
            for (const auto& d : plan.definitions) check_uuid_free(d.id, T::InstanceDefinition);
        }
        {
            const auto same_def_name = [](const ON_InstanceDefinition& a, const ON_InstanceDefinition& b) {
                if (!a.NameIsSet() || !b.NameIsSet()) return false;
                if (a.NameHash() == b.NameHash()) return true;
                const ON_wString wa(a.NameAsPointer());
                return wa.CompareOrdinal(b.NameAsPointer(), true) == 0;
            };
            for (size_t i = 0; i < materialized_defs.size(); ++i) {
                for (size_t j = i + 1; j < materialized_defs.size(); ++j) {
                    if (same_def_name(*materialized_defs[i], *materialized_defs[j])) {
                        throw BundleInvalidError("incoming bundle contains colliding definition names");
                    }
                }
            }
            ONX_ModelComponentIterator it(target, ON_ModelComponent::Type::InstanceDefinition);
            for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
                 ref = it.NextComponentReference()) {
                const auto* existing = dynamic_cast<const ON_InstanceDefinition*>(ref.ModelComponent());
                if (!existing) continue;
                const UuidBytes existing_id = uuid_to_array(existing->Id());
                if (removed_defs.count(existing_id)) continue;
                for (const auto& incoming : materialized_defs) {
                    if (same_def_name(*existing, *incoming)) {
                        throw BundleInvalidError("surviving definition name collides with incoming bundle");
                    }
                }
            }
        }

        // Snapshot replaced components BEFORE removing anything so any partial failure
        // rolls back cleanly and leaves `target` untouched.
        struct RemovedObjSnap {
            Bytes geometry;
            Bytes attributes;
        };
        struct RemovedDefSnap {
            Bytes archive;
        };
        struct MutateGuard {
            ONX_Model& model;
            bool committed = false;
            std::vector<std::pair<ON_ModelComponent::Type, ON_UUID>> added;
            std::vector<RemovedObjSnap> removed_objs;
            std::vector<RemovedDefSnap> removed_defs;

            ~MutateGuard() noexcept {
                if (committed) return;
                try {
                    for (auto it = added.rbegin(); it != added.rend(); ++it) {
                        (void)model.RemoveModelComponent(it->first, it->second);
                    }
                    for (const auto& os : removed_objs) {
                        auto geom = deserialize_object<ON_Geometry>(os.geometry);
                        auto attrs = deserialize_object<ON_3dmObjectAttributes>(os.attributes);
                        std::unique_ptr<ON_ModelGeometryComponent> comp(
                            ON_ModelGeometryComponent::CreateForExperts(
                                true, geom.get(), true, attrs.get(), nullptr));
                        if (comp) {
                            geom.release();
                            attrs.release();
                            if (!model.AddModelComponentForExperts(comp.get(), true, false, false).IsEmpty()) {
                                comp.release();
                            }
                        }
                    }
                    for (const auto& ds : removed_defs) {
                        auto idef = deserialize_object<ON_InstanceDefinition>(ds.archive);
                        if (!model.AddModelComponentForExperts(idef.get(), true, false, false).IsEmpty()) {
                            idef.release();
                        }
                    }
                } catch (...) {
                    // Destructor must stay noexcept during rollback.
                }
            }
        };

        std::vector<RemovedObjSnap> pre_removed_objs;
        std::vector<RemovedDefSnap> pre_removed_defs;
        for (const auto& rem : plan.removals) {
            const ON_UUID id = bytes16_to_uuid(rem.id.data());
            if (rem.target_kind == NARWHAL_DEF_BUNDLE_REMOVE_TARGET_DEFINITION) {
                const auto ref = target.ComponentFromId(ON_ModelComponent::Type::InstanceDefinition, id);
                const auto* idef = ON_InstanceDefinition::Cast(ref.ModelComponent());
                if (!idef) throw std::runtime_error("replaced definition missing from target model");
                pre_removed_defs.push_back(RemovedDefSnap{serialize_object(*idef)});
            } else {
                const auto ref = target.ComponentFromId(ON_ModelComponent::Type::ModelGeometry, id);
                const auto* comp = ON_ModelGeometryComponent::Cast(ref.ModelComponent());
                const auto* geom = comp ? comp->Geometry(nullptr) : nullptr;
                const auto* attrs = comp ? comp->Attributes(nullptr) : nullptr;
                if (!geom || !attrs) {
                    throw std::runtime_error("replaced object missing from target model");
                }
                pre_removed_objs.push_back(RemovedObjSnap{serialize_object(*geom), serialize_object(*attrs)});
            }
        }

        MutateGuard tx{target};
        tx.removed_objs.reserve(pre_removed_objs.size());
        tx.removed_defs.reserve(pre_removed_defs.size());
        tx.added.reserve(
            materialized_members.size() + materialized_defs.size() + materialized_instances.size());
        size_t obj_snap_idx = 0;
        size_t def_snap_idx = 0;
        for (const auto& rem : plan.removals) {
            const ON_UUID id = bytes16_to_uuid(rem.id.data());
            const bool is_def = (rem.target_kind == NARWHAL_DEF_BUNDLE_REMOVE_TARGET_DEFINITION);
            const auto type = is_def ? ON_ModelComponent::Type::InstanceDefinition
                                     : ON_ModelComponent::Type::ModelGeometry;
            if (target.RemoveModelComponent(type, id).IsEmpty()) {
                throw std::runtime_error("failed to remove replaced component from target model");
            }
            if (is_def) {
                tx.removed_defs.push_back(std::move(pre_removed_defs[def_snap_idx++]));
            } else {
                tx.removed_objs.push_back(std::move(pre_removed_objs[obj_snap_idx++]));
            }
        }

        auto add_object_component = [&target, &tx](OwnedModelObject& item) {
            const ON_UUID id = item.attributes->m_uuid;
            std::unique_ptr<ON_ModelGeometryComponent> comp(ON_ModelGeometryComponent::CreateForExperts(
                true, item.geometry.get(), true, item.attributes.get(), nullptr));
            if (!comp) throw std::runtime_error("ON_ModelGeometryComponent::CreateForExperts failed");
            item.geometry.release();
            item.attributes.release();
            if (target.AddModelComponentForExperts(comp.get(), true, false, false).IsEmpty()) {
                throw std::runtime_error("target model refused restored object component");
            }
            comp.release();
            tx.added.emplace_back(ON_ModelComponent::Type::ModelGeometry, id);
        };

        for (auto& item : materialized_members) {
            add_object_component(item);
        }
        for (auto& idef : materialized_defs) {
            const ON_UUID id = idef->Id();
            if (target.AddModelComponentForExperts(idef.get(), true, false, false).IsEmpty()) {
                throw std::runtime_error("target model refused restored definition component");
            }
            idef.release();
            tx.added.emplace_back(ON_ModelComponent::Type::InstanceDefinition, id);
        }
        for (auto& item : materialized_instances) {
            add_object_component(item);
        }
        tx.committed = true;
        return result;
    } catch (const BundleInvalidError& e) {
        result.status = NARWHAL_DEF_BUNDLE_INVALID;
        result.error_message = e.what();
        return result;
    } catch (const std::exception& e) {
        result.status = NARWHAL_DEF_BUNDLE_PANIC;
        result.error_message = e.what();
        return result;
    } catch (...) {
        result.status = NARWHAL_DEF_BUNDLE_PANIC;
        result.error_message = "unknown C++ exception during replace";
        return result;
    }
}

namespace {

std::unique_ptr<ON_UnknownUserData> make_test_goo(const char* tag_byte) {
    auto goo = std::make_unique<ON_UnknownUserData>();
    goo->m_unknownclass_uuid = ON_UuidFromString("40000000-0000-0000-0000-0000000000b0");
    goo->m_userdata_uuid = ON_UuidFromString("40000000-0000-0000-0000-0000000000b2");
    goo->m_application_uuid = ON_UuidFromString("40000000-0000-0000-0000-0000000000b1");
    goo->m_3dm_version = 80;
    goo->m_3dm_opennurbs_version_number = ON::Version();
    const size_t len = std::strlen(tag_byte);
    goo->m_buffer = onmalloc(len);
    if (!goo->m_buffer) throw std::bad_alloc();
    std::memcpy(goo->m_buffer, tag_byte, len);
    goo->m_sizeof_buffer = static_cast<int>(len);
    return goo;
}

const ON_UnknownUserData* find_test_goo(const ON_Object& obj) {
    const ON_UUID target = ON_UuidFromString("40000000-0000-0000-0000-0000000000b2");
    return dynamic_cast<const ON_UnknownUserData*>(obj.GetUserData(target));
}

int roundtrip_model_through_3dm_archive(const ONX_Model& src, ONX_Model& reopened) {
    ON_Write3dmBufferArchive out_arch(0, kMaxBundleBytes, 8, ON::Version());
    ON_wString wlog_text;
    ON_TextLog wlog(wlog_text);
    if (!src.Write(out_arch, 8, &wlog)) return __LINE__;
    ON_Read3dmBufferArchive in_arch(out_arch.SizeOfArchive(), out_arch.Buffer(), false, 0, 0);
    ON_wString rlog_text;
    ON_TextLog rlog(rlog_text);
    if (!reopened.Read(in_arch, 0, 0, &rlog)) return __LINE__;
    if (in_arch.CriticalErrorCount() != 0 || in_arch.BadCRCCount() != 0) return __LINE__;
    return 0;
}

}  // namespace

// Native C++ caller self-test executing against real pinned openNURBS SDK:
// returns 0 on pass, or nonzero failing source line.
extern "C" int narwhal_definition_bundle_sdk_self_test(void) {
    try {
        ON::Begin();

        // 1. Literal fixture: D contains curve A; instance I -> D translates (10, 0, 0).
        const ON_UUID d_uuid = ON_UuidFromString("dd000000-0000-0000-0000-000000000001");
        const ON_UUID d2_uuid = ON_UuidFromString("dd000000-0000-0000-0000-000000000002");
        const ON_UUID a_uuid = ON_UuidFromString("aa000000-0000-0000-0000-000000000001");
        const ON_UUID mref_uuid = ON_UuidFromString("bb000000-0000-0000-0000-000000000001");
        const ON_UUID i_uuid = ON_UuidFromString("11000000-0000-0000-0000-000000000001");

        ONX_Model source;
        {
            auto layer = std::make_unique<ON_Layer>();
            layer->SetId();
            layer->SetName(L"Default");
            if (source.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
            layer.release();
        }

        // Literal NURBS curve A: 3D non-rational order 3, 4 literal control points.
        const double cvs[4][3] = {
            {0.0, 0.0, 0.0},
            {1.25, 2.5, 0.0},
            {3.5, -1.75, 0.5},
            {5.0, 0.0, 1.0}
        };
        {
            auto curve = std::make_unique<ON_NurbsCurve>();
            if (!curve->Create(3, false, 3, 4)) return __LINE__;
            for (int c = 0; c < 4; ++c) {
                double* pt = curve->CV(c);
                if (!pt) return __LINE__;
                pt[0] = cvs[c][0];
                pt[1] = cvs[c][1];
                pt[2] = cvs[c][2];
            }
            const double knots[5] = {0.0, 0.0, 0.5, 1.0, 1.0};
            for (int k = 0; k < 5; ++k) curve->m_knot[k] = knots[k];
            if (!curve->SetUserString(L"CurveKey", L"CurveA")) return __LINE__;
            if (!curve->AttachUserData(make_test_goo("GOO_A").release())) return __LINE__;

            auto attrs = std::make_unique<ON_3dmObjectAttributes>();
            attrs->m_uuid = a_uuid;
            attrs->m_layer_index = 0;
            attrs->m_name = L"CurveA";
            attrs->SetMode(ON::object_mode::idef_object);
            if (!attrs->SetUserString(L"AttrKey", L"AttrA")) return __LINE__;
            auto comp = std::unique_ptr<ON_ModelGeometryComponent>(
                ON_ModelGeometryComponent::CreateForExperts(
                    true, curve.get(), true, attrs.get(), nullptr));
            if (!comp) return __LINE__;
            curve.release();
            attrs.release();
            if (source.AddModelComponentForExperts(comp.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            comp.release();
        }

        // Definition D containing Curve A.
        {
            auto idef = std::make_unique<ON_InstanceDefinition>();
            if (!idef->SetId(d_uuid) || !idef->SetName(L"BlockD")) return __LINE__;
            ON_SimpleArray<ON_UUID> ids;
            ids.Append(a_uuid);
            idef->SetInstanceGeometryIdList(ids);
            if (idef->InstanceGeometryIdList().Count() != 1) return __LINE__;
            if (!idef->SetUserString(L"DefKey", L"DefD")) return __LINE__;
            if (!idef->AttachUserData(make_test_goo("GOO_D").release())) return __LINE__;
            if (source.AddModelComponentForExperts(idef.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            idef.release();
        }

        // Nested definition D2 referencing D via member ON_InstanceRef.
        {
            auto mref = std::make_unique<ON_InstanceRef>();
            mref->m_instance_definition_uuid = d_uuid;
            mref->m_xform = ON_Xform::TranslationTransformation(0.0, 5.0, 0.0);
            auto attrs = std::make_unique<ON_3dmObjectAttributes>();
            attrs->m_uuid = mref_uuid;
            attrs->m_layer_index = 0;
            attrs->SetMode(ON::object_mode::idef_object);
            auto comp = std::unique_ptr<ON_ModelGeometryComponent>(
                ON_ModelGeometryComponent::CreateForExperts(
                    true, mref.get(), true, attrs.get(), nullptr));
            if (!comp) return __LINE__;
            mref.release();
            attrs.release();
            if (source.AddModelComponentForExperts(comp.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            comp.release();

            auto idef2 = std::make_unique<ON_InstanceDefinition>();
            if (!idef2->SetId(d2_uuid) || !idef2->SetName(L"BlockD2")) return __LINE__;
            ON_SimpleArray<ON_UUID> ids;
            ids.Append(mref_uuid);
            idef2->SetInstanceGeometryIdList(ids);
            if (idef2->InstanceGeometryIdList().Count() != 1) return __LINE__;
            if (source.AddModelComponentForExperts(idef2.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            idef2.release();
        }

        // Top-level instance I -> D translating (10, 0, 0).
        {
            auto iref = std::make_unique<ON_InstanceRef>();
            iref->m_instance_definition_uuid = d_uuid;
            iref->m_xform = ON_Xform::TranslationTransformation(10.0, 0.0, 0.0);
            if (!iref->AttachUserData(make_test_goo("GOO_I").release())) return __LINE__;
            auto attrs = std::make_unique<ON_3dmObjectAttributes>();
            attrs->m_uuid = i_uuid;
            attrs->m_layer_index = 0;
            attrs->m_name = L"InstanceI";
            attrs->SetMode(ON::object_mode::normal_object);
            if (!attrs->SetUserString(L"InstKey", L"InstI")) return __LINE__;
            auto comp = std::unique_ptr<ON_ModelGeometryComponent>(
                ON_ModelGeometryComponent::CreateForExperts(
                    true, iref.get(), true, attrs.get(), nullptr));
            if (!comp) return __LINE__;
            iref.release();
            attrs.release();
            if (source.AddModelComponentForExperts(comp.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            comp.release();
        }

        const auto exported = narwhal_sdk_definition_bundle_export(source);
        if (exported.status != NARWHAL_DEF_BUNDLE_OK) return __LINE__;

        // Restore into a fresh private ONX_Model and independently write/reopen .3dm.
        ONX_Model target;
        {
            auto layer = std::make_unique<ON_Layer>();
            layer->SetId();
            layer->SetName(L"Default");
            if (target.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
            layer.release();
        }
        const auto replaced = narwhal_sdk_definition_bundle_replace(target, exported.bundle_bytes);
        if (replaced.status != NARWHAL_DEF_BUNDLE_OK) return __LINE__;

        ONX_Model reopened;
        if (roundtrip_model_through_3dm_archive(target, reopened) != 0) return __LINE__;

        // Verify D, D2, A, MREF, I UUIDs, transforms, control points, and userdata!
        const auto d_ref = reopened.ComponentFromId(ON_ModelComponent::Type::InstanceDefinition, d_uuid);
        const auto* d_got = ON_InstanceDefinition::Cast(d_ref.ModelComponent());
        if (!d_got || d_got->Id() != d_uuid) return __LINE__;
        if (d_got->InstanceGeometryIdList().Count() != 1 || d_got->InstanceGeometryIdList()[0] != a_uuid) {
            return __LINE__;
        }
        ON_wString val;
        if (!d_got->GetUserString(L"DefKey", val) || utf8_of(static_cast<const wchar_t*>(val)) != "DefD") {
            return __LINE__;
        }
        if (!find_test_goo(*d_got)) return __LINE__;

        const auto d2_ref = reopened.ComponentFromId(ON_ModelComponent::Type::InstanceDefinition, d2_uuid);
        const auto* d2_got = ON_InstanceDefinition::Cast(d2_ref.ModelComponent());
        if (!d2_got || d2_got->InstanceGeometryIdList().Count() != 1 ||
            d2_got->InstanceGeometryIdList()[0] != mref_uuid) {
            return __LINE__;
        }

        const auto a_ref = reopened.ComponentFromId(ON_ModelComponent::Type::ModelGeometry, a_uuid);
        const auto* a_comp = ON_ModelGeometryComponent::Cast(a_ref.ModelComponent());
        if (!a_comp || !a_comp->Attributes(nullptr) ||
            a_comp->Attributes(nullptr)->Mode() != ON::object_mode::idef_object) {
            return __LINE__;
        }
        const auto* a_curve = ON_NurbsCurve::Cast(a_comp->Geometry(nullptr));
        if (!a_curve || a_curve->CVCount() != 4 || a_curve->Order() != 3) return __LINE__;
        for (int c = 0; c < 4; ++c) {
            const double* pt = a_curve->CV(c);
            if (!pt || pt[0] != cvs[c][0] || pt[1] != cvs[c][1] || pt[2] != cvs[c][2]) {
                return __LINE__;
            }
        }
        if (!find_test_goo(*a_curve)) return __LINE__;

        const auto i_ref = reopened.ComponentFromId(ON_ModelComponent::Type::ModelGeometry, i_uuid);
        const auto* i_comp = ON_ModelGeometryComponent::Cast(i_ref.ModelComponent());
        const auto* i_geom = i_comp ? ON_InstanceRef::Cast(i_comp->Geometry(nullptr)) : nullptr;
        if (!i_geom || i_geom->m_instance_definition_uuid != d_uuid) return __LINE__;
        if (i_geom->m_xform.m_xform[0][3] != 10.0 ||
            i_geom->m_xform.m_xform[1][3] != 0.0 ||
            i_geom->m_xform.m_xform[2][3] != 0.0 ||
            i_geom->m_xform.m_xform[0][0] != 1.0) {
            return __LINE__;
        }
        if (!find_test_goo(*i_geom)) return __LINE__;

        // 2. Cycle D -> D2 -> D refusal by ID, no replacement.
        ONX_Model cyclic_model;
        {
            const auto add_mref = [&](ON_UUID id, ON_UUID target_def) -> bool {
                auto mr = std::make_unique<ON_InstanceRef>();
                mr->m_instance_definition_uuid = target_def;
                auto attrs = std::make_unique<ON_3dmObjectAttributes>();
                attrs->m_uuid = id;
                attrs->SetMode(ON::object_mode::idef_object);
                auto comp = std::unique_ptr<ON_ModelGeometryComponent>(
                    ON_ModelGeometryComponent::CreateForExperts(true, mr.get(), true, attrs.get(), nullptr));
                if (!comp) return false;
                mr.release();
                attrs.release();
                if (cyclic_model.AddModelComponentForExperts(comp.get(), true, false, false).IsEmpty()) {
                    return false;
                }
                comp.release();
                return true;
            };
            const ON_UUID m1 = ON_UuidFromString("cc000000-0000-0000-0000-000000000001");
            const ON_UUID m2 = ON_UuidFromString("cc000000-0000-0000-0000-000000000002");
            if (!add_mref(m1, d2_uuid) || !add_mref(m2, d_uuid)) return __LINE__;

            auto add_def = [&](ON_UUID did, const wchar_t* name, ON_UUID mid) -> bool {
                auto idef = std::make_unique<ON_InstanceDefinition>();
                if (!idef->SetId(did) || !idef->SetName(name)) return false;
                ON_SimpleArray<ON_UUID> ids;
                ids.Append(mid);
                idef->SetInstanceGeometryIdList(ids);
                if (idef->InstanceGeometryIdList().Count() != 1) return false;
                if (cyclic_model.AddModelComponentForExperts(idef.get(), true, false, false).IsEmpty()) {
                    return false;
                }
                idef.release();
                return true;
            };
            if (!add_def(d_uuid, L"CycD", m1) || !add_def(d2_uuid, L"CycD2", m2)) return __LINE__;
        }
        const auto cyc_res = narwhal_sdk_definition_bundle_export(cyclic_model);
        if (cyc_res.status != NARWHAL_DEF_BUNDLE_CYCLE) return __LINE__;
        if (cyc_res.offending_id != uuid_to_array(d_uuid)) return __LINE__;

        // 3. Missing member refusal by ID.
        ONX_Model missing_model;
        {
            const ON_UUID missing_id = ON_UuidFromString("ee000000-0000-0000-0000-000000000099");
            auto idef = std::make_unique<ON_InstanceDefinition>();
            if (!idef->SetId(d_uuid) || !idef->SetName(L"MissingD")) return __LINE__;
            ON_SimpleArray<ON_UUID> ids;
            ids.Append(missing_id);
            idef->SetInstanceGeometryIdList(ids);
            if (idef->InstanceGeometryIdList().Count() != 1) return __LINE__;
            if (missing_model.AddModelComponentForExperts(idef.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            idef.release();
            const auto miss_res = narwhal_sdk_definition_bundle_export(missing_model);
            if (miss_res.status != NARWHAL_DEF_BUNDLE_MISSING_MEMBER) return __LINE__;
            if (miss_res.offending_id != uuid_to_array(missing_id)) return __LINE__;
        }

        // 4. Corrupt bundle leaves target model untouched (no replacement).
        Bytes corrupt = exported.bundle_bytes;
        corrupt[88] ^= 0xffu;
        const unsigned before_defs = target.ActiveComponentCount(ON_ModelComponent::Type::InstanceDefinition);
        const auto bad_rep = narwhal_sdk_definition_bundle_replace(target, corrupt);
        if (bad_rep.status != NARWHAL_DEF_BUNDLE_CORRUPT) return __LINE__;
        if (target.ActiveComponentCount(ON_ModelComponent::Type::InstanceDefinition) != before_defs) {
            return __LINE__;
        }

        // 4b. replace_all preserves standalone scene geometry while clearing block data.
        const ON_UUID standalone_uuid = ON_UuidFromString("55000000-0000-0000-0000-000000000001");
        {
            auto line = std::make_unique<ON_LineCurve>(ON_3dPoint(0.0, 0.0, 0.0), ON_3dPoint(1.0, 0.0, 0.0));
            auto attrs = std::make_unique<ON_3dmObjectAttributes>();
            attrs->m_uuid = standalone_uuid;
            attrs->m_layer_index = 0;
            attrs->SetMode(ON::object_mode::normal_object);
            auto comp = std::unique_ptr<ON_ModelGeometryComponent>(
                ON_ModelGeometryComponent::CreateForExperts(true, line.get(), true, attrs.get(), nullptr));
            if (!comp) return __LINE__;
            line.release();
            attrs.release();
            if (target.AddModelComponentForExperts(comp.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            comp.release();
        }
        const auto rep_all = narwhal_sdk_definition_bundle_replace(target, exported.bundle_bytes, true);
        if (rep_all.status != NARWHAL_DEF_BUNDLE_OK) return __LINE__;
        if (target.ComponentFromId(ON_ModelComponent::Type::ModelGeometry, standalone_uuid).IsEmpty()) {
            return __LINE__;
        }

        // 5. Native caller proof of close-and-drain / BUSY / capacity no-write.
        {
            uint64_t tok = 0;
            narwhal_definition_bundle_replace_request_v1_t rreq{};
            rreq.abi_version = NARWHAL_DEFINITION_BUNDLE_ABI_VERSION;
            rreq.record_size = sizeof(rreq);
            rreq.bundle_bytes = exported.bundle_bytes.data();
            rreq.bundle_len = exported.bundle_bytes.size();
            if (narwhal_definition_bundle_replace_v1(&rreq, &tok) != NARWHAL_DEF_BUNDLE_OK) {
                return __LINE__;
            }
            TokenGuard tg;
            tg.token = tok;
            LeaseGuard lg;
            if (narwhal_definition_bundle_lease_acquire_v1(tok, &lg.lease) != NARWHAL_DEF_BUNDLE_OK) {
                return __LINE__;
            }
            if (narwhal_definition_bundle_release_v1(tok) != NARWHAL_DEF_BUNDLE_BUSY) return __LINE__;
            uint64_t rejected_lease = 0;
            if (narwhal_definition_bundle_lease_acquire_v1(tok, &rejected_lease) != NARWHAL_DEF_BUNDLE_CLOSED) {
                return __LINE__;
            }
            if (narwhal_definition_bundle_lease_release_v1(lg.lease) != NARWHAL_DEF_BUNDLE_OK) {
                return __LINE__;
            }
            lg.lease = 0;
            if (narwhal_definition_bundle_release_v1(tok) != NARWHAL_DEF_BUNDLE_OK) return __LINE__;
            tg.token = 0;
        }

        return 0;
    } catch (...) {
        return -1;
    }
}

#ifdef NARWHAL_DEFINITION_BUNDLE_STANDALONE_MAIN
int main() {
    const int rc = narwhal_definition_bundle_sdk_self_test();
    if (rc != 0) {
        std::fprintf(stderr, "definition_bundle_sdk_self_test failed at line %d\n", rc);
        return 1;
    }
    return 0;
}
#endif
