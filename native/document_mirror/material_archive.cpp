// SPDX-License-Identifier: GPL-3.0-or-later
// SDK glue for A1 tables: exact material archives and transactional reference-safe
// replacement (#668).
//
// Uses pinned openNURBS SDK surfaces (ONX_Model, ON_ModelComponent/manifest,
// ON_Read/Write3dmBufferArchive) and Rust admission/lifecycle exports declared in
// include/narwhal_material_archive.h. Requires no CPython initialization.

#include "opennurbs.h"
#include "opennurbs_extensions.h"
#include "include/narwhal_material_archive.h"

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <limits>
#include <memory>
#include <new>
#include <stdexcept>
#include <string>
#include <vector>

#if defined(_WIN32)
#define NARWHAL_MATERIAL_EXPORT __declspec(dllexport)
#else
#define NARWHAL_MATERIAL_EXPORT __attribute__((visibility("default")))
#endif

static_assert(sizeof(ON_UUID) == 16, "ON_UUID must be 16 bytes");

namespace {

constexpr int kArchive3dmVersion = 80;
constexpr size_t kMaxStreamBytes = 64u * 1024u * 1024u;
constexpr uint32_t kStreamHeaderSize = 64u;
constexpr uint32_t kMaterialRecordPrefixSize = 80u;
constexpr uint32_t kLayerRefRecordSize = 40u;
constexpr uint32_t kObjectRefRecordSize = 48u;
constexpr uint32_t kRecordKindMaterial = 1u;
constexpr uint32_t kRecordKindLayerRef = 2u;
constexpr uint32_t kRecordKindObjectRef = 3u;

using Bytes = std::vector<uint8_t>;

void uuid_to_bytes(const ON_UUID& id, uint8_t out[16]) {
    std::memcpy(out, &id, 16);
}

ON_UUID bytes_to_uuid(const uint8_t in[16]) {
    ON_UUID id{};
    std::memcpy(&id, in, 16);
    return id;
}

std::string utf8_from_wide(const wchar_t* wide) {
    if (!wide || !*wide) {
        return {};
    }
    const ON_wString w(wide);
    const ON_String s(w);
    return s.Array() ? std::string(s.Array(), static_cast<size_t>(s.Length())) : std::string();
}

uint32_t read_u32_le(const Bytes& buf, size_t at) {
    if (at + 4 > buf.size()) {
        throw std::runtime_error("truncated u32 in material archive stream");
    }
    return static_cast<uint32_t>(buf[at]) |
           (static_cast<uint32_t>(buf[at + 1]) << 8) |
           (static_cast<uint32_t>(buf[at + 2]) << 16) |
           (static_cast<uint32_t>(buf[at + 3]) << 24);
}

int32_t read_i32_le(const Bytes& buf, size_t at) {
    return static_cast<int32_t>(read_u32_le(buf, at));
}

uint64_t read_u64_le(const Bytes& buf, size_t at) {
    if (at + 8 > buf.size()) {
        throw std::runtime_error("truncated u64 in material archive stream");
    }
    uint64_t v = 0;
    for (size_t i = 0; i < 8; ++i) {
        v |= static_cast<uint64_t>(buf[at + i]) << (8u * i);
    }
    return v;
}

uint32_t material_source_to_abi(ON::object_material_source src) {
    switch (src) {
        case ON::material_from_layer:
            return NARWHAL_MATERIAL_SOURCE_FROM_LAYER;
        case ON::material_from_object:
            return NARWHAL_MATERIAL_SOURCE_FROM_OBJECT;
        case ON::material_from_parent:
            return NARWHAL_MATERIAL_SOURCE_FROM_PARENT;
        default:
            throw std::runtime_error("unsupported ON::object_material_source");
    }
}

ON::object_material_source abi_to_material_source(uint32_t abi) {
    switch (abi) {
        case NARWHAL_MATERIAL_SOURCE_FROM_LAYER:
            return ON::material_from_layer;
        case NARWHAL_MATERIAL_SOURCE_FROM_OBJECT:
            return ON::material_from_object;
        case NARWHAL_MATERIAL_SOURCE_FROM_PARENT:
            return ON::material_from_parent;
        default:
            throw std::runtime_error("unsupported ABI material source");
    }
}

Bytes serialize_object(const ON_Object& object) {
    std::unique_ptr<ON_Object> copy(object.Duplicate());
    if (!copy) {
        throw std::runtime_error("SDK object duplication failed");
    }
    // Preserve archivable userdata even if m_userdata_copycount == 0 prevented Duplicate()
    // from copying it, without mutating the source object (avoiding DeleteAfterWrite).
    for (const auto* u = object.FirstUserData(); u; u = u->Next()) {
        if (copy->GetUserData(u->m_userdata_uuid) != nullptr || !u->Archive()) {
            continue;
        }
        std::unique_ptr<ON_Object> dup_ud(u->Duplicate());
        ON_UserData* ud = dup_ud ? ON_UserData::Cast(dup_ud.get()) : nullptr;
        if (!ud || !copy->AttachUserData(ud)) {
            throw std::runtime_error("cannot preserve archivable userdata copy");
        }
        dup_ud.release();
    }
    ON_Write3dmBufferArchive archive(0, kMaxStreamBytes, kArchive3dmVersion, ON::Version());
    if (!archive.WriteObject(*copy)) {
        throw std::runtime_error("SDK object serialization failed");
    }
    const auto* data = static_cast<const uint8_t*>(archive.Buffer());
    const size_t size = archive.SizeOfArchive();
    if (!data || size == 0) {
        throw std::runtime_error("SDK object serialization produced empty archive");
    }
    return Bytes(data, data + size);
}

template <typename T>
std::unique_ptr<T> deserialize_object(const uint8_t* data, size_t len) {
    if (!data || len == 0) {
        throw std::runtime_error("empty SDK object archive");
    }
    ON_Read3dmBufferArchive archive(len, data, false, kArchive3dmVersion, ON::Version());
    archive.SetReferencedComponentIndexMapping(false);
    ON_Object* raw = nullptr;
    const int rc = archive.ReadObject(&raw);
    std::unique_ptr<ON_Object> owned(raw);
    if (rc != 1 || !owned) {
        throw std::runtime_error("SDK object archive read failed");
    }
    T* typed = T::Cast(owned.get());
    if (!typed) {
        throw std::runtime_error("SDK object archive decoded unexpected type");
    }
    owned.release();
    return std::unique_ptr<T>(typed);
}

void reserve_index_gaps(ONX_Model& model, ON_ModelComponent::Type type, unsigned target_limit, const char* name) {
    while (model.ComponentIndexLimit(type) < target_limit) {
        const unsigned before = model.ComponentIndexLimit(type);
        auto placeholder = std::make_unique<ON_ModelComponent>(type);
        placeholder->SetId();
        auto ref = model.AddModelComponentForExperts(placeholder.get(), true, true, true);
        if (ref.IsEmpty()) {
            throw std::runtime_error(std::string("cannot reserve ") + name + " index gap");
        }
        placeholder.release();
        const ON_UUID id = ref.ModelComponent()->Id();
        ref = ON_ModelComponentReference::Empty;
        if (model.RemoveModelComponent(type, id).IsEmpty() ||
            model.ComponentIndexLimit(type) != before + 1) {
            throw std::runtime_error(std::string("cannot reserve ") + name + " index gap");
        }
    }
    if (model.ComponentIndexLimit(type) != target_limit) {
        throw std::runtime_error(std::string(name) + " index gap limit mismatch");
    }
}

struct ExportedMaterial {
    int32_t slot_index = 0;
    uint8_t material_id[16]{};
    std::string name;
    Bytes archive;
};

struct DecodedMaterial {
    int32_t slot_index = 0;
    ON_UUID material_id{};
    std::string name;
    Bytes archive;
};

struct DecodedLayerRef {
    int32_t layer_index = 0;
    int32_t material_index = -1;
    ON_UUID layer_id{};
};

struct DecodedObjectRef {
    int32_t layer_index = -1;
    int32_t material_index = -1;
    uint32_t material_source = 0;
    ON_UUID object_id{};
};

struct DecodedStream {
    uint64_t token = 0;
    uint64_t generation = 0;
    uint32_t stream_kind = 0;
    uint32_t manifest_limit = 0;
    std::vector<DecodedMaterial> materials;
    std::vector<DecodedLayerRef> layer_refs;
    std::vector<DecodedObjectRef> object_refs;
};

Bytes read_stream_bytes(uint64_t token) {
    const int64_t needed = narwhal_material_archive_read_v1(token, nullptr, 0);
    if (needed < 0) {
        throw std::runtime_error("narwhal_material_archive_read_v1 size query failed");
    }
    Bytes buf(static_cast<size_t>(needed));
    const int64_t got = narwhal_material_archive_read_v1(token, buf.data(), buf.size());
    if (got != needed) {
        throw std::runtime_error("narwhal_material_archive_read_v1 read failed");
    }
    return buf;
}

DecodedStream decode_stream(const Bytes& buf) {
    if (buf.size() < kStreamHeaderSize) {
        throw std::runtime_error("material archive stream shorter than header");
    }
    if (read_u32_le(buf, 0) != NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION ||
        read_u32_le(buf, 4) != kStreamHeaderSize) {
        throw std::runtime_error("unexpected material archive header ABI/size");
    }
    DecodedStream out;
    out.token = read_u64_le(buf, 8);
    out.generation = read_u64_le(buf, 16);
    out.stream_kind = read_u32_le(buf, 24);
    out.manifest_limit = read_u32_le(buf, 28);
    const uint64_t mat_count = read_u64_le(buf, 32);
    const uint64_t layer_count = read_u64_le(buf, 40);
    const uint64_t obj_count = read_u64_le(buf, 48);

    size_t at = kStreamHeaderSize;
    for (uint64_t i = 0; i < mat_count; ++i) {
        if (at + kMaterialRecordPrefixSize > buf.size()) {
            throw std::runtime_error("truncated material record");
        }
        if (read_u32_le(buf, at) != NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION) {
            throw std::runtime_error("material record ABI version mismatch");
        }
        const uint32_t rec_size = read_u32_le(buf, at + 4);
        if (rec_size < kMaterialRecordPrefixSize || at + rec_size > buf.size()) {
            throw std::runtime_error("invalid material record size");
        }
        if (read_u32_le(buf, at + 8) != kRecordKindMaterial) {
            throw std::runtime_error("unexpected material record kind");
        }
        DecodedMaterial m;
        m.slot_index = read_i32_le(buf, at + 12);
        m.material_id = bytes_to_uuid(&buf[at + 16]);
        const uint64_t name_len = read_u64_le(buf, at + 32);
        const uint64_t archive_len = read_u64_le(buf, at + 40);
        const uint64_t payload_budget = static_cast<uint64_t>(rec_size - kMaterialRecordPrefixSize);
        if (name_len > payload_budget || archive_len != payload_budget - name_len) {
            throw std::runtime_error("material record payload length mismatch");
        }
        const size_t name_off = at + kMaterialRecordPrefixSize;
        const size_t arch_off = name_off + static_cast<size_t>(name_len);
        m.name.assign(reinterpret_cast<const char*>(&buf[name_off]), static_cast<size_t>(name_len));
        m.archive.assign(buf.begin() + static_cast<std::ptrdiff_t>(arch_off),
                         buf.begin() + static_cast<std::ptrdiff_t>(arch_off + archive_len));
        out.materials.push_back(std::move(m));
        at += rec_size;
    }

    for (uint64_t i = 0; i < layer_count; ++i) {
        if (at + kLayerRefRecordSize > buf.size()) {
            throw std::runtime_error("truncated layer ref record");
        }
        if (read_u32_le(buf, at) != NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION ||
            read_u32_le(buf, at + 4) != kLayerRefRecordSize ||
            read_u32_le(buf, at + 8) != kRecordKindLayerRef) {
            throw std::runtime_error("invalid layer ref record");
        }
        DecodedLayerRef l;
        l.layer_index = read_i32_le(buf, at + 12);
        l.material_index = read_i32_le(buf, at + 16);
        l.layer_id = bytes_to_uuid(&buf[at + 24]);
        out.layer_refs.push_back(l);
        at += kLayerRefRecordSize;
    }

    for (uint64_t i = 0; i < obj_count; ++i) {
        if (at + kObjectRefRecordSize > buf.size()) {
            throw std::runtime_error("truncated object ref record");
        }
        if (read_u32_le(buf, at) != NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION ||
            read_u32_le(buf, at + 4) != kObjectRefRecordSize ||
            read_u32_le(buf, at + 8) != kRecordKindObjectRef) {
            throw std::runtime_error("invalid object ref record");
        }
        DecodedObjectRef o;
        o.layer_index = read_i32_le(buf, at + 12);
        o.material_index = read_i32_le(buf, at + 16);
        o.material_source = read_u32_le(buf, at + 20);
        o.object_id = bytes_to_uuid(&buf[at + 32]);
        out.object_refs.push_back(o);
        at += kObjectRefRecordSize;
    }

    if (at != buf.size()) {
        throw std::runtime_error("trailing bytes in material archive stream");
    }
    return out;
}

int32_t snapshot_from_sdk_model(const ONX_Model& model, uint64_t generation, uint64_t* out_token) {
    if (!out_token) {
        return NARWHAL_MATERIAL_ARCHIVE_INVALID;
    }
    std::vector<ExportedMaterial> mats;
    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::RenderMaterial);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* mat = dynamic_cast<const ON_Material*>(ref.ModelComponent());
            if (!mat) {
                return NARWHAL_MATERIAL_ARCHIVE_INVALID;
            }
            ExportedMaterial em;
            em.slot_index = mat->Index();
            uuid_to_bytes(mat->Id(), em.material_id);
            em.name = utf8_from_wide(mat->NameIsSet() ? mat->NameAsPointer() : L"");
            em.archive = serialize_object(*mat);
            mats.push_back(std::move(em));
        }
    }

    std::vector<narwhal_material_archive_entry_v1_t> c_mats(mats.size());
    for (size_t i = 0; i < mats.size(); ++i) {
        auto& dst = c_mats[i];
        const auto& src = mats[i];
        dst.abi_version = NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION;
        dst.record_size = static_cast<uint32_t>(sizeof(narwhal_material_archive_entry_v1_t));
        dst.slot_index = src.slot_index;
        dst.flags = 0;
        std::memcpy(dst.material_id, src.material_id, 16);
        dst.name = src.name.empty() ? nullptr : reinterpret_cast<const uint8_t*>(src.name.data());
        dst.name_len = src.name.size();
        dst.archive = src.archive.data();
        dst.archive_len = src.archive.size();
    }

    std::vector<narwhal_material_layer_ref_v1_t> c_layers;
    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::Layer);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* layer = dynamic_cast<const ON_Layer*>(ref.ModelComponent());
            if (!layer) {
                return NARWHAL_MATERIAL_ARCHIVE_INVALID;
            }
            narwhal_material_layer_ref_v1_t lr{};
            lr.abi_version = NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION;
            lr.record_size = static_cast<uint32_t>(sizeof(narwhal_material_layer_ref_v1_t));
            lr.layer_index = layer->Index();
            lr.material_index = layer->RenderMaterialIndex();
            uuid_to_bytes(layer->Id(), lr.layer_id);
            c_layers.push_back(lr);
        }
    }

    std::vector<narwhal_material_object_ref_v1_t> c_objects;
    for (const auto type : {ON_ModelComponent::Type::ModelGeometry, ON_ModelComponent::Type::RenderLight}) {
        ONX_ModelComponentIterator it(model, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!comp) {
                return NARWHAL_MATERIAL_ARCHIVE_INVALID;
            }
            const auto* attrs = comp->Attributes(nullptr);
            if (!attrs) {
                return NARWHAL_MATERIAL_ARCHIVE_INVALID;
            }
            narwhal_material_object_ref_v1_t obj{};
            obj.abi_version = NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION;
            obj.record_size = static_cast<uint32_t>(sizeof(narwhal_material_object_ref_v1_t));
            obj.layer_index = attrs->m_layer_index;
            obj.material_index = attrs->m_material_index;
            obj.material_source = material_source_to_abi(attrs->MaterialSource());
            obj.flags = 0;
            uuid_to_bytes(attrs->m_uuid, obj.object_id);
            c_objects.push_back(obj);
        }
    }

    narwhal_material_archive_snapshot_request_v1_t req{};
    req.abi_version = NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION;
    req.record_size = static_cast<uint32_t>(sizeof(narwhal_material_archive_snapshot_request_v1_t));
    req.manifest_limit = model.ComponentIndexLimit(ON_ModelComponent::Type::RenderMaterial);
    req.flags = 0;
    req.generation = generation;
    req.materials = c_mats.empty() ? nullptr : c_mats.data();
    req.material_count = c_mats.size();
    req.layer_refs = c_layers.empty() ? nullptr : c_layers.data();
    req.layer_ref_count = c_layers.size();
    req.object_refs = c_objects.empty() ? nullptr : c_objects.data();
    req.object_ref_count = c_objects.size();

    return narwhal_material_archive_snapshot_v1(&req, out_token);
}

std::unique_ptr<ONX_Model> build_private_replacement_model(const ONX_Model& source, const DecodedStream& stream) {
    auto target = std::make_unique<ONX_Model>();
    target->m_settings = source.m_settings;
    target->m_properties = source.m_properties;

    {
        ON_ClassArray<ON_UserString> strings;
        source.GetDocumentUserStrings(strings);
        for (int i = 0; i < strings.Count(); ++i) {
            const ON_wString key(static_cast<const wchar_t*>(strings[i].m_key));
            const ON_wString value(static_cast<const wchar_t*>(strings[i].m_string_value));
            if (!target->SetDocumentUserString(key, value)) {
                throw std::runtime_error("cannot copy document user string");
            }
        }
    }

    // 1. Rebuild RenderMaterial table with exact logical slots and gaps.
    for (const auto& mat_rec : stream.materials) {
        if (mat_rec.slot_index < 0) {
            throw std::runtime_error("negative material slot index");
        }
        reserve_index_gaps(*target, ON_ModelComponent::Type::RenderMaterial,
                           static_cast<unsigned>(mat_rec.slot_index), "RenderMaterial");
        auto mat = deserialize_object<ON_Material>(mat_rec.archive.data(), mat_rec.archive.size());
        if (mat->Id() != mat_rec.material_id) {
            throw std::runtime_error("material UUID mismatch against archive");
        }
        if (!mat->SetIndex(mat_rec.slot_index)) {
            throw std::runtime_error("cannot assign material slot index");
        }
        auto ref = target->AddModelComponentForExperts(mat.get(), true, false, false);
        if (ref.IsEmpty()) {
            throw std::runtime_error("SDK refused RenderMaterial addition");
        }
        mat.release();
        if (ref.ModelComponent()->Index() != mat_rec.slot_index ||
            ref.ModelComponent()->Id() != mat_rec.material_id) {
            throw std::runtime_error("SDK mutated RenderMaterial slot or UUID");
        }
    }
    if (target->ComponentIndexLimit(ON_ModelComponent::Type::RenderMaterial) < stream.manifest_limit) {
        reserve_index_gaps(*target, ON_ModelComponent::Type::RenderMaterial, stream.manifest_limit, "RenderMaterial");
    }

    // 2. Copy layers preserving indices, gaps, and exact RenderMaterialIndex.
    {
        ONX_ModelComponentIterator it(source, ON_ModelComponent::Type::Layer);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* src_layer = dynamic_cast<const ON_Layer*>(ref.ModelComponent());
            if (!src_layer || src_layer->Index() < 0) {
                throw std::runtime_error("invalid source layer");
            }
            reserve_index_gaps(*target, ON_ModelComponent::Type::Layer,
                               static_cast<unsigned>(src_layer->Index()), "Layer");
            const Bytes layer_bytes = serialize_object(*src_layer);
            auto layer = deserialize_object<ON_Layer>(layer_bytes.data(), layer_bytes.size());
            if (!layer->SetIndex(src_layer->Index())) {
                throw std::runtime_error("cannot set layer index");
            }
            for (const auto& lr : stream.layer_refs) {
                if (lr.layer_id == src_layer->Id()) {
                    layer->SetRenderMaterialIndex(lr.material_index);
                    break;
                }
            }
            auto added = target->AddModelComponentForExperts(layer.get(), true, false, false);
            if (added.IsEmpty()) {
                throw std::runtime_error("SDK refused layer addition");
            }
            layer.release();
        }
    }

    // 3. Copy geometry objects preserving UUIDs, layers, MaterialIndex, and MaterialSource.
    for (const auto type : {ON_ModelComponent::Type::ModelGeometry, ON_ModelComponent::Type::RenderLight}) {
        ONX_ModelComponentIterator it(source, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!comp) {
                throw std::runtime_error("invalid source object component");
            }
            const auto* src_geom = comp->Geometry(nullptr);
            const auto* src_attrs = comp->Attributes(nullptr);
            if (!src_geom || !src_attrs) {
                throw std::runtime_error("incomplete source object");
            }
            const Bytes geom_bytes = serialize_object(*src_geom);
            const Bytes attr_bytes = serialize_object(*src_attrs);
            auto geom = deserialize_object<ON_Geometry>(geom_bytes.data(), geom_bytes.size());
            auto attrs = deserialize_object<ON_3dmObjectAttributes>(attr_bytes.data(), attr_bytes.size());
            for (const auto& obj_ref : stream.object_refs) {
                if (obj_ref.object_id == src_attrs->m_uuid) {
                    attrs->m_layer_index = obj_ref.layer_index;
                    attrs->m_material_index = obj_ref.material_index;
                    attrs->SetMaterialSource(abi_to_material_source(obj_ref.material_source));
                    break;
                }
            }
            std::unique_ptr<ON_ModelGeometryComponent> new_comp(
                ON_ModelGeometryComponent::CreateForExperts(true, geom.get(), true, attrs.get(), nullptr));
            if (!new_comp) {
                throw std::runtime_error("SDK refused object component creation");
            }
            geom.release();
            attrs.release();
            auto added = target->AddModelComponentForExperts(new_comp.get(), true, false, false);
            if (added.IsEmpty()) {
                throw std::runtime_error("SDK refused object component addition");
            }
            new_comp.release();
        }
    }

    return target;
}

const ON_Material* find_material_by_id(const ONX_Model& model, const ON_UUID& id) {
    ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::RenderMaterial);
    for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
        const auto* mat = dynamic_cast<const ON_Material*>(ref.ModelComponent());
        if (mat && mat->Id() == id) {
            return mat;
        }
    }
    return nullptr;
}

const ON_Layer* find_layer_by_id(const ONX_Model& model, const ON_UUID& id) {
    ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::Layer);
    for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
        const auto* layer = dynamic_cast<const ON_Layer*>(ref.ModelComponent());
        if (layer && layer->Id() == id) {
            return layer;
        }
    }
    return nullptr;
}

const ON_3dmObjectAttributes* find_object_attrs_by_id(const ONX_Model& model, const ON_UUID& id) {
    ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::ModelGeometry);
    for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
        const auto* comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
        const auto* attrs = comp ? comp->Attributes(nullptr) : nullptr;
        if (attrs && attrs->m_uuid == id) {
            return attrs;
        }
    }
    return nullptr;
}

struct ScopedToken {
    uint64_t value = 0;
    ScopedToken() = default;
    ScopedToken(const ScopedToken&) = delete;
    ScopedToken& operator=(const ScopedToken&) = delete;
    ~ScopedToken() {
        if (value != 0) {
            (void)narwhal_material_archive_release_v1(value);
        }
    }
    uint64_t disarm() {
        const uint64_t v = value;
        value = 0;
        return v;
    }
};

}  // namespace

extern "C" {

// Native SDK witness exercising the pinned openNURBS SDK without CPython:
//  - Literal fixture: M at index 3 (slots 0..2 gaps), diffuse RGB(10,20,30), texture "tex.png",
//    layer L -> material index 3, object A FromObject/3, object B FromLayer.
//  - Snapshots via Rust, verifies capacity-query/no-write & exact read, runs transactional
//    replacement into a private ONX_Model, writes/reopens a .3dm buffer independently, and
//    verifies failure atomicity (failed replacement leaves source unchanged & emits no token).
// Returns 0 on pass, or a nonzero source line / status diagnostic on failure.
NARWHAL_MATERIAL_EXPORT int32_t narwhal_material_archive_sdk_self_test_v1(void) {
    try {
        ON::Begin();
        if (narwhal_material_archive_abi() != NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION) {
            return __LINE__;
        }

        const ON_UUID mat_id = ON_UuidFromString("11111111-2222-3333-4444-555555555553");
        const ON_UUID layer_id = ON_UuidFromString("22222222-3333-4444-5555-666666666660");
        const ON_UUID obj_a_id = ON_UuidFromString("33333333-4444-5555-6666-777777777761");
        const ON_UUID obj_b_id = ON_UuidFromString("44444444-5555-6666-7777-888888888862");
        const ON_UUID obj_c_id = ON_UuidFromString("55555555-6666-7777-8888-999999999963");

        ONX_Model source;
        // Reserve slots 0, 1, 2 as deleted gaps so M sits at exact slot 3.
        reserve_index_gaps(source, ON_ModelComponent::Type::RenderMaterial, 3u, "RenderMaterial");
        {
            auto mat = std::make_unique<ON_Material>();
            if (!mat->SetId(mat_id) || !mat->SetName(L"M") || !mat->SetIndex(3)) {
                return __LINE__;
            }
            mat->SetDiffuse(ON_Color(10, 20, 30));
            ON_Texture tex;
            tex.m_type = ON_Texture::TYPE::bitmap_texture;
            tex.m_image_file_reference.SetFullPath(L"tex.png", false);
            if (mat->AddTexture(tex) < 0) {
                return __LINE__;
            }
            auto ref = source.AddModelComponentForExperts(mat.get(), true, false, false);
            if (ref.IsEmpty() || ref.ModelComponent()->Index() != 3) {
                return __LINE__;
            }
            mat.release();
        }
        {
            auto layer = std::make_unique<ON_Layer>();
            if (!layer->SetId(layer_id) || !layer->SetName(L"L") || !layer->SetIndex(0)) {
                return __LINE__;
            }
            layer->SetRenderMaterialIndex(3);
            auto ref = source.AddModelComponentForExperts(layer.get(), true, false, false);
            if (ref.IsEmpty()) {
                return __LINE__;
            }
            layer.release();
        }
        {
            auto pt_a = std::make_unique<ON_Point>(ON_3dPoint(1.0, 2.0, 3.0));
            auto attrs_a = std::make_unique<ON_3dmObjectAttributes>();
            attrs_a->m_uuid = obj_a_id;
            attrs_a->m_name = L"A";
            attrs_a->m_layer_index = 0;
            attrs_a->m_material_index = 3;
            attrs_a->SetMaterialSource(ON::material_from_object);
            std::unique_ptr<ON_ModelGeometryComponent> comp_a(
                ON_ModelGeometryComponent::CreateForExperts(true, pt_a.get(), true, attrs_a.get(), nullptr));
            if (!comp_a) {
                return __LINE__;
            }
            pt_a.release();
            attrs_a.release();
            auto ref = source.AddModelComponentForExperts(comp_a.get(), true, false, false);
            if (ref.IsEmpty()) {
                return __LINE__;
            }
            comp_a.release();
        }
        {
            auto pt_b = std::make_unique<ON_Point>(ON_3dPoint(4.0, 5.0, 6.0));
            auto attrs_b = std::make_unique<ON_3dmObjectAttributes>();
            attrs_b->m_uuid = obj_b_id;
            attrs_b->m_name = L"B";
            attrs_b->m_layer_index = 0;
            attrs_b->m_material_index = -1;
            attrs_b->SetMaterialSource(ON::material_from_layer);
            std::unique_ptr<ON_ModelGeometryComponent> comp_b(
                ON_ModelGeometryComponent::CreateForExperts(true, pt_b.get(), true, attrs_b.get(), nullptr));
            if (!comp_b) {
                return __LINE__;
            }
            pt_b.release();
            attrs_b.release();
            auto ref = source.AddModelComponentForExperts(comp_b.get(), true, false, false);
            if (ref.IsEmpty()) {
                return __LINE__;
            }
            comp_b.release();
        }
        {
            auto pt_c = std::make_unique<ON_Point>(ON_3dPoint(7.0, 8.0, 9.0));
            auto attrs_c = std::make_unique<ON_3dmObjectAttributes>();
            attrs_c->m_uuid = obj_c_id;
            attrs_c->m_name = L"C";
            attrs_c->m_layer_index = 0;
            attrs_c->m_material_index = -1;
            attrs_c->SetMaterialSource(ON::material_from_parent);
            std::unique_ptr<ON_ModelGeometryComponent> comp_c(
                ON_ModelGeometryComponent::CreateForExperts(true, pt_c.get(), true, attrs_c.get(), nullptr));
            if (!comp_c) {
                return __LINE__;
            }
            pt_c.release();
            attrs_c.release();
            auto ref = source.AddModelComponentForExperts(comp_c.get(), true, false, false);
            if (ref.IsEmpty()) {
                return __LINE__;
            }
            comp_c.release();
        }

        ScopedToken snap_owner;
        if (snapshot_from_sdk_model(source, 10, &snap_owner.value) != NARWHAL_MATERIAL_ARCHIVE_OK ||
            snap_owner.value == 0) {
            return __LINE__;
        }
        const uint64_t snap_tok = snap_owner.value;

        // Capacity-query / short-buffer no-write check.
        const int64_t required = narwhal_material_archive_read_v1(snap_tok, nullptr, 0);
        if (required <= static_cast<int64_t>(kStreamHeaderSize)) {
            return __LINE__;
        }
        Bytes sentinel_buf(static_cast<size_t>(required - 1), 0xA5);
        if (narwhal_material_archive_read_v1(snap_tok, sentinel_buf.data(), sentinel_buf.size()) != required) {
            return __LINE__;
        }
        for (uint8_t byte : sentinel_buf) {
            if (byte != 0xA5) {
                return __LINE__;
            }
        }

        const DecodedStream snap_stream = decode_stream(read_stream_bytes(snap_tok));
        if (snap_stream.materials.size() != 1 || snap_stream.materials[0].slot_index != 3) {
            return __LINE__;
        }

        // Refused replacement (renumber M3 -> 0 without updating L/A refs) must refuse DANGLING_REF
        // and leave *failed_tok untouched and source untouched.
        {
            narwhal_material_archive_entry_v1_t bad_entry{};
            bad_entry.abi_version = NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION;
            bad_entry.record_size = static_cast<uint32_t>(sizeof(narwhal_material_archive_entry_v1_t));
            bad_entry.slot_index = 0;
            uuid_to_bytes(mat_id, bad_entry.material_id);
            bad_entry.name = reinterpret_cast<const uint8_t*>(snap_stream.materials[0].name.data());
            bad_entry.name_len = snap_stream.materials[0].name.size();
            bad_entry.archive = snap_stream.materials[0].archive.data();
            bad_entry.archive_len = snap_stream.materials[0].archive.size();

            narwhal_material_archive_replace_request_v1_t bad_req{};
            bad_req.abi_version = NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION;
            bad_req.record_size = static_cast<uint32_t>(sizeof(narwhal_material_archive_replace_request_v1_t));
            bad_req.target_manifest_limit = 4;
            bad_req.flags = NARWHAL_MATERIAL_ARCHIVE_FLAG_INHERIT_SOURCE_REFS;
            bad_req.source_token = snap_tok;
            bad_req.expected_source_generation = 10;
            bad_req.materials = &bad_entry;
            bad_req.material_count = 1;

            uint64_t failed_tok = 0xDEADBEEFCAFEBABEULL;
            const int32_t rc = narwhal_material_archive_replace_v1(&bad_req, &failed_tok);
            if (rc != NARWHAL_MATERIAL_ARCHIVE_DANGLING_REF || failed_tok != 0xDEADBEEFCAFEBABEULL) {
                return __LINE__;
            }
        }

        // Valid replacement preserving slot 3, inheriting source refs, then reconstructing private ONX_Model.
        ScopedToken repl_owner;
        {
            narwhal_material_archive_entry_v1_t ok_entry{};
            ok_entry.abi_version = NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION;
            ok_entry.record_size = static_cast<uint32_t>(sizeof(narwhal_material_archive_entry_v1_t));
            ok_entry.slot_index = 3;
            uuid_to_bytes(mat_id, ok_entry.material_id);
            ok_entry.name = reinterpret_cast<const uint8_t*>(snap_stream.materials[0].name.data());
            ok_entry.name_len = snap_stream.materials[0].name.size();
            ok_entry.archive = snap_stream.materials[0].archive.data();
            ok_entry.archive_len = snap_stream.materials[0].archive.size();

            narwhal_material_archive_replace_request_v1_t ok_req{};
            ok_req.abi_version = NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION;
            ok_req.record_size = static_cast<uint32_t>(sizeof(narwhal_material_archive_replace_request_v1_t));
            ok_req.target_manifest_limit = 4;
            ok_req.flags = NARWHAL_MATERIAL_ARCHIVE_FLAG_INHERIT_SOURCE_REFS;
            ok_req.source_token = snap_tok;
            ok_req.expected_source_generation = 10;
            ok_req.materials = &ok_entry;
            ok_req.material_count = 1;

            if (narwhal_material_archive_replace_v1(&ok_req, &repl_owner.value) != NARWHAL_MATERIAL_ARCHIVE_OK ||
                repl_owner.value == 0) {
                return __LINE__;
            }
        }
        const uint64_t repl_tok = repl_owner.value;

        const DecodedStream repl_stream = decode_stream(read_stream_bytes(repl_tok));
        auto private_model = build_private_replacement_model(source, repl_stream);

        // Verify exact in-memory private ONX_Model preserves M at index 3, L->3, A FromObject/3,
        // B FromLayer, C FromParent, tex.png, and RGB(10,20,30).
        const ON_Material* priv_m = find_material_by_id(*private_model, mat_id);
        const ON_Layer* priv_l = find_layer_by_id(*private_model, layer_id);
        const ON_3dmObjectAttributes* priv_a = find_object_attrs_by_id(*private_model, obj_a_id);
        const ON_3dmObjectAttributes* priv_b = find_object_attrs_by_id(*private_model, obj_b_id);
        const ON_3dmObjectAttributes* priv_c = find_object_attrs_by_id(*private_model, obj_c_id);
        if (!priv_m || !priv_l || !priv_a || !priv_b || !priv_c) {
            return __LINE__;
        }
        if (priv_m->Index() != 3 ||
            priv_m->Diffuse().Red() != 10 || priv_m->Diffuse().Green() != 20 || priv_m->Diffuse().Blue() != 30 ||
            priv_m->m_textures.Count() != 1 ||
            utf8_from_wide(priv_m->m_textures[0].m_image_file_reference.FullPath()) != "tex.png" ||
            priv_l->RenderMaterialIndex() != 3 ||
            priv_a->MaterialSource() != ON::material_from_object || priv_a->m_material_index != 3 ||
            priv_b->MaterialSource() != ON::material_from_layer ||
            priv_c->MaterialSource() != ON::material_from_parent) {
            return __LINE__;
        }

        // Write private_model with ONX_Model::Write and independently reopen with ONX_Model::Read.
        ON_Write3dmBufferArchive out_3dm(0, kMaxStreamBytes, kArchive3dmVersion, ON::Version());
        ON_wString write_log_text;
        ON_TextLog write_log(write_log_text);
        if (!private_model->Write(out_3dm, 8, &write_log)) {
            return __LINE__;
        }
        ONX_Model reopened;
        ON_Read3dmBufferArchive in_3dm(out_3dm.SizeOfArchive(), out_3dm.Buffer(), false, 0, 0);
        ON_wString read_log_text;
        ON_TextLog read_log(read_log_text);
        if (!reopened.Read(in_3dm, 0, 0, &read_log)) {
            return __LINE__;
        }
        const ON_Material* re_m = find_material_by_id(reopened, mat_id);
        const ON_Layer* re_l = find_layer_by_id(reopened, layer_id);
        const ON_3dmObjectAttributes* re_a = find_object_attrs_by_id(reopened, obj_a_id);
        const ON_3dmObjectAttributes* re_b = find_object_attrs_by_id(reopened, obj_b_id);
        const ON_3dmObjectAttributes* re_c = find_object_attrs_by_id(reopened, obj_c_id);
        if (!re_m || !re_l || !re_a || !re_b || !re_c) {
            return __LINE__;
        }
        if (re_m->Diffuse().Red() != 10 || re_m->Diffuse().Green() != 20 || re_m->Diffuse().Blue() != 30 ||
            re_m->m_textures.Count() != 1 ||
            utf8_from_wide(re_m->m_textures[0].m_image_file_reference.FullPath()).find("tex.png") == std::string::npos ||
            re_l->RenderMaterialIndex() != re_m->Index() ||
            re_a->MaterialSource() != ON::material_from_object || re_a->m_material_index != re_m->Index() ||
            re_b->MaterialSource() != ON::material_from_layer ||
            re_c->MaterialSource() != ON::material_from_parent) {
            return __LINE__;
        }

        // Release tokens cleanly; double release must return ABSENT.
        const uint64_t rel_repl = repl_owner.disarm();
        const uint64_t rel_snap = snap_owner.disarm();
        if (narwhal_material_archive_release_v1(rel_repl) != NARWHAL_MATERIAL_ARCHIVE_OK ||
            narwhal_material_archive_release_v1(rel_repl) != NARWHAL_MATERIAL_ARCHIVE_ABSENT ||
            narwhal_material_archive_release_v1(rel_snap) != NARWHAL_MATERIAL_ARCHIVE_OK ||
            narwhal_material_archive_release_v1(rel_snap) != NARWHAL_MATERIAL_ARCHIVE_ABSENT) {
            return __LINE__;
        }
        return 0;
    } catch (...) {
        return -NARWHAL_MATERIAL_ARCHIVE_PANIC;
    }
}

}  // extern "C"

#ifdef NARWHAL_MATERIAL_ARCHIVE_TEST_MAIN
int main() {
    return narwhal_material_archive_sdk_self_test_v1();
}
#endif
