// SPDX-License-Identifier: GPL-3.0-or-later
// A1 tables: openNURBS SDK glue for exact group archive snapshot & private replacement (#667).
// Operates strictly on private/archive ONX_Model instances without requiring CPython.

#include "include/narwhal_group_archive.h"

#if __has_include("opennurbs.h")
#include "opennurbs.h"
#include "opennurbs_extensions.h"
#elif __has_include("../lib/opennurbs/opennurbs.h")
#include "../lib/opennurbs/opennurbs.h"
#include "../lib/opennurbs/opennurbs_extensions.h"
#else
#include "bindings.h"
#endif

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <limits>
#include <memory>
#include <set>
#include <stdexcept>
#include <string>
#include <unordered_map>
#include <utility>
#include <vector>

// Ours (static openNURBS, opennurbs_render_content.cpp): attaches a copied render content
// to our private ONX_Model without touching any external document.
void SetModel(const ON_RenderContent& rc, ONX_Model& model);

namespace {

constexpr int kArchive3dmVersion = 80;
constexpr size_t kMaxDmStreamBytes = 512u * 1024u * 1024u;
constexpr size_t kReplaceHeaderSize = 48u;
constexpr size_t kReplaceSlotPrefixSize = 56u;
constexpr size_t kChangedObjectPrefixSize = 40u;

using Bytes = std::vector<uint8_t>;

uint32_t read_u32_le(const uint8_t* data, size_t at) {
    return static_cast<uint32_t>(data[at]) |
           (static_cast<uint32_t>(data[at + 1]) << 8) |
           (static_cast<uint32_t>(data[at + 2]) << 16) |
           (static_cast<uint32_t>(data[at + 3]) << 24);
}

int32_t read_i32_le(const uint8_t* data, size_t at) {
    return static_cast<int32_t>(read_u32_le(data, at));
}

uint64_t read_u64_le(const uint8_t* data, size_t at) {
    uint64_t value = 0;
    for (size_t i = 0; i < 8; ++i) {
        value |= static_cast<uint64_t>(data[at + i]) << (8u * i);
    }
    return value;
}

void uuid_to_bytes(const ON_UUID& id, uint8_t out[16]) {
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

ON_UUID bytes_to_uuid(const uint8_t in[16]) {
    ON_UUID id = ON_nil_uuid;
    id.Data1 = (static_cast<ON__UINT32>(in[0]) << 24) |
               (static_cast<ON__UINT32>(in[1]) << 16) |
               (static_cast<ON__UINT32>(in[2]) << 8) |
               static_cast<ON__UINT32>(in[3]);
    id.Data2 = static_cast<ON__UINT16>((static_cast<ON__UINT16>(in[4]) << 8) | in[5]);
    id.Data3 = static_cast<ON__UINT16>((static_cast<ON__UINT16>(in[6]) << 8) | in[7]);
    std::memcpy(id.Data4, in + 8, 8);
    return id;
}

std::string utf8_from_wstr(const wchar_t* ptr) {
    if (!ptr) {
        return std::string();
    }
    const ON_wString w(ptr);
    const ON_String s(w);
    if (!s.Array() || s.Length() <= 0) {
        return std::string();
    }
    return std::string(s.Array(), static_cast<size_t>(s.Length()));
}

void write_diag_out(uint8_t* error_buf,
                    size_t error_capacity,
                    uint64_t* error_len,
                    const std::string& message) {
    if (error_len) {
        *error_len = static_cast<uint64_t>(message.size());
    }
    if (error_buf && message.size() <= error_capacity && !message.empty()) {
        std::memcpy(error_buf, message.data(), message.size());
    }
}

bool is_goo(const ON_UserData& item) {
    return item.IsUnknownUserData() || dynamic_cast<const ON_UnknownUserData*>(&item) != nullptr;
}

std::unique_ptr<ON_UnknownUserData> clone_goo(const ON_UserData& item) {
    const auto* from = dynamic_cast<const ON_UnknownUserData*>(&item);
    if (!from) {
        throw std::runtime_error("unknown native userdata has an unexpected class");
    }
    if (from->m_sizeof_buffer < 0 || (from->m_sizeof_buffer > 0 && !from->m_buffer) ||
        static_cast<size_t>(from->m_sizeof_buffer) > NARWHAL_GROUP_ARCHIVE_MAX_ARCHIVE_BYTES) {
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
        if (!goo->m_buffer) {
            throw std::bad_alloc();
        }
        std::memcpy(goo->m_buffer, from->m_buffer, static_cast<size_t>(from->m_sizeof_buffer));
        goo->m_sizeof_buffer = from->m_sizeof_buffer;
    }
    return goo;
}

void carry_userdata(const ON_Object& object, ON_Object& target) {
    std::vector<ON_UserData*> order;
    std::vector<std::unique_ptr<ON_UnknownUserData>> clones;
    for (const auto* item = object.FirstUserData(); item; item = item->Next()) {
        if (is_goo(*item)) {
            clones.push_back(clone_goo(*item));
            order.push_back(clones.back().get());
            continue;
        }
        auto* copied = target.GetUserData(item->m_userdata_uuid);
        if (!copied) {
            if (item->m_userdata_copycount == 0) {
                continue;
            }
            throw std::runtime_error("native userdata cannot be copied for group archive");
        }
        copied->m_userdata_copycount = item->m_userdata_copycount;
        order.push_back(copied);
    }
    if (!clones.empty()) {
        std::vector<ON_UserData*> held;
        for (auto* u = target.FirstUserData(); u; u = u->Next()) {
            held.push_back(u);
        }
        for (auto* u : held) {
            if (!target.DetachUserData(u)) {
                throw std::runtime_error("cannot detach native userdata during group archive");
            }
            if (std::find(order.begin(), order.end(), u) == order.end()) {
                delete u;
            }
        }
        for (auto it = order.rbegin(); it != order.rend(); ++it) {
            if (!target.AttachUserData(*it)) {
                throw std::runtime_error("cannot attach native userdata during group archive");
            }
            for (auto& clone : clones) {
                if (clone.get() == *it) {
                    clone.release();
                }
            }
        }
    }
}

// ReadObjectUserData prepends each item, reversing the archive's list order.
// Re-attaching head-to-tail restores the archive's original userdata order.
void reverse_userdata_order(ON_Object& target) {
    std::vector<ON_UserData*> held;
    for (auto* u = target.FirstUserData(); u; u = u->Next()) {
        held.push_back(u);
    }
    if (held.size() < 2) {
        return;
    }
    for (auto* u : held) {
        if (!target.DetachUserData(u)) {
            throw std::runtime_error("cannot reorder group userdata");
        }
    }
    for (auto* u : held) {
        if (!target.AttachUserData(u)) {
            throw std::runtime_error("cannot reattach group userdata");
        }
    }
}

Bytes write_group_archive(const ON_Group& group) {
    std::unique_ptr<ON_Object> copy(group.Duplicate());
    if (!copy) {
        throw std::runtime_error("group duplication failed");
    }
    carry_userdata(group, *copy);
    ON_Write3dmBufferArchive archive(
        0, NARWHAL_GROUP_ARCHIVE_MAX_ARCHIVE_BYTES, kArchive3dmVersion, ON::Version());
    if (!archive.WriteObject(*copy)) {
        throw std::runtime_error("group archive serialization failed or exceeded limit");
    }
    const auto* data = static_cast<const uint8_t*>(archive.Buffer());
    return Bytes(data, data + archive.SizeOfArchive());
}

std::unique_ptr<ON_Group> read_group_archive(const uint8_t* data, size_t len) {
    ON_Read3dmBufferArchive archive(len, data, false, kArchive3dmVersion, ON::Version());
    archive.SetReferencedComponentIndexMapping(false);
    ON_Object* raw = nullptr;
    const int rc = archive.ReadObject(&raw);
    std::unique_ptr<ON_Object> owned(raw);
    if (rc != 1 || !owned) {
        throw std::runtime_error("group archive read failed");
    }
    ON_Group* typed = ON_Group::Cast(owned.get());
    if (!typed) {
        throw std::runtime_error("group archive did not decode to ON_Group");
    }
    reverse_userdata_order(*typed);
    owned.release();
    return std::unique_ptr<ON_Group>(typed);
}

struct ExtractedGroup {
    uint8_t uuid[16];
    uint32_t index;
    std::string name;
    Bytes archive;
};

std::vector<ExtractedGroup> extract_groups(const ONX_Model& model) {
    std::vector<ExtractedGroup> out;
    size_t total_payload = 64u;
    ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::Group);
    for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
         ref = it.NextComponentReference()) {
        if (out.size() >= NARWHAL_GROUP_ARCHIVE_MAX_GROUPS) {
            throw std::runtime_error("group count exceeds 1024");
        }
        const auto* group = dynamic_cast<const ON_Group*>(ref.ModelComponent());
        if (!group) {
            throw std::runtime_error("unsupported native group component");
        }
        if (group->Index() < 0) {
            throw std::runtime_error("group component has unset index");
        }
        if (ON_UuidIsNil(group->Id())) {
            throw std::runtime_error("group component has nil UUID");
        }
        if (model.Manifest().ItemFromIndex(ON_ModelComponent::Type::Group, group->Index()).Id() !=
            group->Id()) {
            throw std::runtime_error("group is not at its manifest index");
        }
        ExtractedGroup item{};
        uuid_to_bytes(group->Id(), item.uuid);
        item.index = static_cast<uint32_t>(group->Index());
        item.name = utf8_from_wstr(group->NameIsSet() ? group->NameAsPointer() : L"");
        if (item.name.size() > NARWHAL_GROUP_ARCHIVE_MAX_NAME_BYTES) {
            throw std::runtime_error("group name exceeds 64 KiB");
        }
        item.archive = write_group_archive(*group);
        if (item.archive.empty() || item.archive.size() > NARWHAL_GROUP_ARCHIVE_MAX_ARCHIVE_BYTES) {
            throw std::runtime_error("group archive size out of bounds");
        }
        const size_t rec_size = 48u + item.name.size() + item.archive.size();
        if (rec_size > NARWHAL_GROUP_ARCHIVE_MAX_PAYLOAD_BYTES - total_payload) {
            throw std::runtime_error("aggregate group archive payload exceeds 128 MiB");
        }
        total_payload += rec_size;
        out.push_back(std::move(item));
    }
    return out;
}

struct ExtractedObject {
    uint8_t uuid[16];
    std::vector<int32_t> groups;
};

std::vector<ExtractedObject> extract_objects(const ONX_Model& model) {
    std::vector<ExtractedObject> out;
    size_t total_memberships = 0u;
    constexpr size_t kMaxTotalMemberships = 4000000u;
    for (const auto type :
         {ON_ModelComponent::Type::ModelGeometry, ON_ModelComponent::Type::RenderLight}) {
        ONX_ModelComponentIterator it(model, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            if (out.size() >= NARWHAL_GROUP_ARCHIVE_MAX_OBJECTS) {
                throw std::runtime_error("object count exceeds 100000");
            }
            const auto* comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!comp) {
                throw std::runtime_error("unsupported native model geometry component");
            }
            const auto* attrs = comp->Attributes(nullptr);
            if (!attrs) {
                throw std::runtime_error("model geometry component missing attributes");
            }
            ExtractedObject row{};
            uuid_to_bytes(attrs->m_uuid, row.uuid);
            const int count = attrs->GroupCount();
            const int* list = attrs->GroupList();
            if (count > 0 && list) {
                if (static_cast<size_t>(count) > NARWHAL_GROUP_ARCHIVE_MAX_SLOTS ||
                    static_cast<size_t>(count) > kMaxTotalMemberships - total_memberships) {
                    throw std::runtime_error("object group membership count exceeds bounds");
                }
                total_memberships += static_cast<size_t>(count);
                row.groups.reserve(static_cast<size_t>(count));
                for (int i = 0; i < count; ++i) {
                    row.groups.push_back(static_cast<int32_t>(list[i]));
                }
            }
            out.push_back(std::move(row));
        }
    }
    return out;
}

struct DecodedSlot {
    bool is_hole;
    uint32_t index;
    uint8_t uuid[16];
    std::string name;
    Bytes archive;
};

struct DecodedChangedObject {
    uint8_t uuid[16];
    std::vector<int32_t> new_groups;
};

struct DecodedReplacement {
    std::vector<DecodedSlot> slots;
    std::vector<DecodedChangedObject> changed_objects;
};

DecodedReplacement decode_replacement_bytes(const uint8_t* data, size_t len) {
    if (len < kReplaceHeaderSize) {
        throw std::runtime_error("replacement payload truncated header");
    }
    if (read_u32_le(data, 0) != NARWHAL_GROUP_ARCHIVE_ABI_VERSION ||
        read_u32_le(data, 4) != kReplaceHeaderSize ||
        read_u32_le(data, 8) != NARWHAL_GROUP_ARCHIVE_KIND_REPLACE_HEADER) {
        throw std::runtime_error("invalid replacement payload header");
    }
    const uint64_t slot_count = read_u64_le(data, 24);
    const uint64_t changed_count = read_u64_le(data, 40);
    if (slot_count > NARWHAL_GROUP_ARCHIVE_MAX_SLOTS ||
        changed_count > NARWHAL_GROUP_ARCHIVE_MAX_OBJECTS) {
        throw std::runtime_error("replacement payload counts exceed bounds");
    }

    DecodedReplacement out;
    out.slots.reserve(static_cast<size_t>(slot_count));
    out.changed_objects.reserve(static_cast<size_t>(changed_count));
    size_t at = kReplaceHeaderSize;

    for (uint64_t i = 0; i < slot_count; ++i) {
        if (len - at < kReplaceSlotPrefixSize) {
            throw std::runtime_error("truncated replacement slot record");
        }
        const uint32_t abi = read_u32_le(data, at);
        const uint32_t rec_size = read_u32_le(data, at + 4);
        const uint32_t kind = read_u32_le(data, at + 8);
        const uint32_t flags = read_u32_le(data, at + 12);
        const uint32_t index = read_u32_le(data, at + 16);
        const uint64_t name_len = read_u64_le(data, at + 40);
        const uint64_t archive_len = read_u64_le(data, at + 48);
        if (abi != NARWHAL_GROUP_ARCHIVE_ABI_VERSION ||
            kind != NARWHAL_GROUP_ARCHIVE_KIND_REPLACE_SLOT ||
            rec_size < kReplaceSlotPrefixSize ||
            rec_size > len - at) {
            throw std::runtime_error("malformed replacement slot record");
        }
        if (name_len > NARWHAL_GROUP_ARCHIVE_MAX_NAME_BYTES ||
            archive_len > NARWHAL_GROUP_ARCHIVE_MAX_ARCHIVE_BYTES ||
            kReplaceSlotPrefixSize + static_cast<size_t>(name_len) +
                    static_cast<size_t>(archive_len) !=
                rec_size) {
            throw std::runtime_error("replacement slot size mismatch");
        }
        DecodedSlot slot{};
        slot.is_hole = (flags & NARWHAL_GROUP_ARCHIVE_SLOT_HOLE) != 0;
        slot.index = index;
        std::memcpy(slot.uuid, data + at + 24, 16);
        const size_t name_start = at + kReplaceSlotPrefixSize;
        const size_t arch_start = name_start + static_cast<size_t>(name_len);
        slot.name.assign(reinterpret_cast<const char*>(data + name_start),
                         static_cast<size_t>(name_len));
        slot.archive.assign(data + arch_start, data + arch_start + static_cast<size_t>(archive_len));
        out.slots.push_back(std::move(slot));
        at += rec_size;
    }

    for (uint64_t i = 0; i < changed_count; ++i) {
        if (len - at < kChangedObjectPrefixSize) {
            throw std::runtime_error("truncated changed-object record");
        }
        const uint32_t abi = read_u32_le(data, at);
        const uint32_t rec_size = read_u32_le(data, at + 4);
        const uint32_t kind = read_u32_le(data, at + 8);
        const uint64_t count = read_u64_le(data, at + 32);
        if (abi != NARWHAL_GROUP_ARCHIVE_ABI_VERSION ||
            kind != NARWHAL_GROUP_ARCHIVE_KIND_CHANGED_OBJECT ||
            count > NARWHAL_GROUP_ARCHIVE_MAX_SLOTS ||
            kChangedObjectPrefixSize + static_cast<size_t>(count) * 4u != rec_size ||
            rec_size > len - at) {
            throw std::runtime_error("malformed changed-object record");
        }
        DecodedChangedObject obj{};
        std::memcpy(obj.uuid, data + at + 16, 16);
        obj.new_groups.reserve(static_cast<size_t>(count));
        size_t pos = at + kChangedObjectPrefixSize;
        for (uint64_t j = 0; j < count; ++j) {
            obj.new_groups.push_back(read_i32_le(data, pos));
            pos += 4;
        }
        out.changed_objects.push_back(std::move(obj));
        at += rec_size;
    }

    if (at != len) {
        throw std::runtime_error("trailing bytes in replacement payload");
    }
    return out;
}

void reserve_index_gaps(ONX_Model& model,
                        ON_ModelComponent::Type type,
                        unsigned limit,
                        const char* name) {
    while (model.ComponentIndexLimit(type) < limit) {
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
            throw std::runtime_error(std::string("cannot remove ") + name + " gap placeholder");
        }
    }
    if (model.ComponentIndexLimit(type) != limit) {
        throw std::runtime_error(std::string(name) + " index limit mismatch");
    }
}

std::unique_ptr<ONX_Model> clone_model_with_groups(const ONX_Model& source,
                                                   const DecodedReplacement& replacement) {
    auto out = std::make_unique<ONX_Model>();
    out->m_settings = source.m_settings;
    out->m_properties = source.m_properties;

    {
        ON_ClassArray<ON_UserString> doc_strings;
        source.GetDocumentUserStrings(doc_strings);
        for (int i = 0; i < doc_strings.Count(); ++i) {
            if (!out->SetDocumentUserString(doc_strings[i].m_key, doc_strings[i].m_string_value)) {
                throw std::runtime_error("failed copying document user string");
            }
        }
    }

    // 1. Copy Layers preserving indices and gaps.
    {
        ONX_ModelComponentIterator it(source, ON_ModelComponent::Type::Layer);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* src_layer = dynamic_cast<const ON_Layer*>(ref.ModelComponent());
            if (!src_layer || src_layer->Index() < 0) {
                throw std::runtime_error("invalid source layer");
            }
            std::unique_ptr<ON_Object> dup(src_layer->Duplicate());
            auto* layer = ON_Layer::Cast(dup.get());
            if (!layer) {
                throw std::runtime_error("layer duplication failed");
            }
            reserve_index_gaps(*out, ON_ModelComponent::Type::Layer,
                               static_cast<unsigned>(src_layer->Index()), "layer");
            if (!layer->SetIndex(src_layer->Index())) {
                throw std::runtime_error("cannot set layer index");
            }
            if (out->AddModelComponentForExperts(layer, true, false, false).IsEmpty()) {
                throw std::runtime_error("failed inserting cloned layer");
            }
            dup.release();
        }
    }

    // 2. Copy DimStyles preserving indices and gaps.
    {
        ONX_ModelComponentIterator it(source, ON_ModelComponent::Type::DimStyle);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* src_style = dynamic_cast<const ON_DimStyle*>(ref.ModelComponent());
            if (!src_style || src_style->Index() < 0) {
                throw std::runtime_error("invalid source dimstyle");
            }
            std::unique_ptr<ON_Object> dup(src_style->Duplicate());
            auto* style = ON_DimStyle::Cast(dup.get());
            if (!style) {
                throw std::runtime_error("dimstyle duplication failed");
            }
            reserve_index_gaps(*out, ON_ModelComponent::Type::DimStyle,
                               static_cast<unsigned>(src_style->Index()), "dimension style");
            if (out->AddManagedModelComponent(style, false).IsEmpty()) {
                throw std::runtime_error("failed inserting cloned dimstyle");
            }
            dup.release();
        }
    }

    // 3. Copy all non-Group component tables preserving indices and gaps.
    const ON_ModelComponent::Type non_group_tables[] = {
        ON_ModelComponent::Type::RenderMaterial,
        ON_ModelComponent::Type::LinePattern,
        ON_ModelComponent::Type::TextStyle,
        ON_ModelComponent::Type::HatchPattern,
        ON_ModelComponent::Type::InstanceDefinition,
        ON_ModelComponent::Type::Image,
        ON_ModelComponent::Type::TextureMapping,
        ON_ModelComponent::Type::HistoryRecord,
        ON_ModelComponent::Type::SectionStyle,
        ON_ModelComponent::Type::EmbeddedFile,
        ON_ModelComponent::Type::RenderContent,
    };
    for (const auto type : non_group_tables) {
        ONX_ModelComponentIterator it(source, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* src_comp = ref.ModelComponent();
            if (!src_comp) {
                throw std::runtime_error("null component in source model");
            }
            std::unique_ptr<ON_Object> dup(src_comp->Duplicate());
            ON_ModelComponent* comp = (type == ON_ModelComponent::Type::Image)
                                          ? static_cast<ON_ModelComponent*>(ON_Bitmap::Cast(dup.get()))
                                          : ON_ModelComponent::Cast(dup.get());
            if (!comp) {
                throw std::runtime_error("component duplication failed");
            }
            if (src_comp->Index() != ON_UNSET_INT_INDEX) {
                if (src_comp->Index() < 0) {
                    throw std::runtime_error("negative component index");
                }
                reserve_index_gaps(*out, type, static_cast<unsigned>(src_comp->Index()),
                                   "component");
                if (!comp->SetIndex(src_comp->Index())) {
                    throw std::runtime_error("cannot set component index");
                }
            }
            auto added = out->AddModelComponentForExperts(comp, true, false, false);
            if (added.IsEmpty()) {
                throw std::runtime_error("failed inserting cloned component");
            }
            dup.release();
            if (const auto* rc = ON_RenderContent::Cast(added.ModelComponent())) {
                SetModel(*rc, *out);
            }
        }
    }

    // 4. Rebuild the Group table atomically from ReplacementSlot records.
    for (const auto& slot : replacement.slots) {
        reserve_index_gaps(*out, ON_ModelComponent::Type::Group, slot.index, "group");
        const ON_UUID slot_uuid = bytes_to_uuid(slot.uuid);
        if (slot.is_hole) {
            auto placeholder = std::make_unique<ON_ModelComponent>(ON_ModelComponent::Type::Group);
            if (!placeholder->SetId(slot_uuid)) {
                throw std::runtime_error("cannot set hole placeholder UUID");
            }
            auto ref = out->AddModelComponentForExperts(placeholder.get(), true, true, true);
            if (ref.IsEmpty()) {
                throw std::runtime_error("cannot insert hole placeholder");
            }
            placeholder.release();
            ref = ON_ModelComponentReference::Empty;
            if (out->RemoveModelComponent(ON_ModelComponent::Type::Group, slot_uuid).IsEmpty()) {
                throw std::runtime_error("cannot delete hole placeholder");
            }
            continue;
        }
        auto group = read_group_archive(slot.archive.data(), slot.archive.size());
        if (!group->SetId(slot_uuid)) {
            throw std::runtime_error("cannot restore group UUID");
        }
        const ON_wString wname(slot.name.c_str());
        if (slot.name.empty() ? !group->ClearName() : !group->SetName(static_cast<const wchar_t*>(wname))) {
            throw std::runtime_error("cannot restore group name");
        }
        if (!group->SetIndex(static_cast<int>(slot.index))) {
            throw std::runtime_error("cannot restore group index");
        }
        auto ref = out->AddModelComponentForExperts(group.get(), true, false, false);
        if (ref.IsEmpty()) {
            throw std::runtime_error("failed inserting restored group");
        }
        group.release();
        if (ref.ModelComponent()->Index() != static_cast<int>(slot.index) ||
            ref.ModelComponent()->Id() != slot_uuid) {
            throw std::runtime_error("restored group index or UUID mismatch");
        }
    }

    // 5. Copy plug-in user tables.
    for (int i = 0; i < source.m_userdata_table.Count(); ++i) {
        if (!source.m_userdata_table[i]) {
            throw std::runtime_error("null plug-in user table entry");
        }
        out->m_userdata_table.Append(new ONX_Model_UserData(*source.m_userdata_table[i]));
    }

    // 6. Copy objects and apply C changed-object group membership records atomically.
    std::unordered_map<std::string, const DecodedChangedObject*> changed_by_uuid;
    changed_by_uuid.reserve(replacement.changed_objects.size());
    for (const auto& ch : replacement.changed_objects) {
        changed_by_uuid.emplace(
            std::string(reinterpret_cast<const char*>(ch.uuid), 16), &ch);
    }

    for (const auto type :
         {ON_ModelComponent::Type::ModelGeometry, ON_ModelComponent::Type::RenderLight}) {
        ONX_ModelComponentIterator it(source, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!comp || !comp->Geometry(nullptr) || !comp->Attributes(nullptr)) {
                throw std::runtime_error("incomplete source model object");
            }
            std::unique_ptr<ON_Object> g_dup(comp->Geometry(nullptr)->Duplicate());
            std::unique_ptr<ON_Object> a_dup(comp->Attributes(nullptr)->Duplicate());
            auto* geometry = ON_Geometry::Cast(g_dup.get());
            auto* attrs = ON_3dmObjectAttributes::Cast(a_dup.get());
            if (!geometry || !attrs) {
                throw std::runtime_error("object duplication failed");
            }
            carry_userdata(*comp->Geometry(nullptr), *geometry);
            carry_userdata(*comp->Attributes(nullptr), *attrs);

            uint8_t obj_uuid[16];
            uuid_to_bytes(attrs->m_uuid, obj_uuid);
            const auto ch_it = changed_by_uuid.find(
                std::string(reinterpret_cast<const char*>(obj_uuid), 16));
            if (ch_it != changed_by_uuid.end()) {
                attrs->RemoveFromAllGroups();
                for (const int32_t idx : ch_it->second->new_groups) {
                    if (idx < 0 ||
                        out->ComponentFromIndex(ON_ModelComponent::Type::Group, idx).IsEmpty()) {
                        throw std::runtime_error("changed-object target group missing");
                    }
                    attrs->AddToGroup(idx);
                }
            }

            // Final coherence check on every object in the private replacement model.
            for (int gi = 0; gi < attrs->GroupCount(); ++gi) {
                const int idx = attrs->GroupList()[gi];
                if (idx < 0 ||
                    out->ComponentFromIndex(ON_ModelComponent::Type::Group, idx).IsEmpty()) {
                    throw std::runtime_error("post-replacement dangling group reference");
                }
            }

            std::unique_ptr<ON_ModelGeometryComponent> new_comp(
                ON_ModelGeometryComponent::CreateForExperts(true, geometry, true, attrs, nullptr));
            if (!new_comp) {
                throw std::runtime_error("failed creating cloned geometry component");
            }
            g_dup.release();
            a_dup.release();
            if (out->AddModelComponentForExperts(new_comp.get(), true, false, false).IsEmpty()) {
                throw std::runtime_error("failed inserting cloned geometry component");
            }
            new_comp.release();
        }
    }

    return out;
}

std::unique_ptr<ONX_Model> read_3dm_bytes(const uint8_t* bytes, size_t len) {
    if (!bytes || len == 0 || len > kMaxDmStreamBytes) {
        throw std::runtime_error("invalid 3dm input span");
    }
    ON_Read3dmBufferArchive archive(len, bytes, false, 0, 0);
    auto model = std::make_unique<ONX_Model>();
    ON_wString log_text;
    ON_TextLog log(log_text);
    if (!model->Read(archive, 0, 0, &log)) {
        throw std::runtime_error("failed reading 3dm archive");
    }
    return model;
}

Bytes write_3dm_bytes(ONX_Model& model) {
    ON_Write3dmBufferArchive archive(0, kMaxDmStreamBytes, 0, 0);
    ON_wString log_text;
    ON_TextLog log(log_text);
    if (!model.Write(archive, 8, &log)) {
        throw std::runtime_error("failed writing replacement 3dm archive");
    }
    const auto* data = static_cast<const uint8_t*>(archive.Buffer());
    return Bytes(data, data + archive.SizeOfArchive());
}

Bytes read_rust_token_bytes(uint64_t token) {
    const int64_t required = narwhal_group_archive_read_v1(token, nullptr, 0);
    if (required < 0) {
        throw std::runtime_error("group archive read query failed");
    }
    Bytes buf(static_cast<size_t>(required), 0);
    if (required > 0) {
        const int64_t copied = narwhal_group_archive_read_v1(token, buf.data(), buf.size());
        if (copied != required) {
            throw std::runtime_error("group archive read copy mismatch");
        }
    }
    return buf;
}

int32_t snapshot_model_impl(const ONX_Model& model,
                            uint64_t* out_token,
                            uint8_t* error_buf,
                            size_t error_capacity,
                            uint64_t* error_len) {
    const auto groups = extract_groups(model);
    std::vector<narwhal_group_archive_group_input_v1_t> inputs;
    inputs.reserve(groups.size());
    for (const auto& g : groups) {
        narwhal_group_archive_group_input_v1_t item{};
        item.abi_version = NARWHAL_GROUP_ARCHIVE_ABI_VERSION;
        item.record_size = sizeof(item);
        std::memcpy(item.uuid, g.uuid, 16);
        item.index = g.index;
        item.flags = 0;
        item.name = g.name.empty() ? nullptr : reinterpret_cast<const uint8_t*>(g.name.data());
        item.name_len = static_cast<uint64_t>(g.name.size());
        item.archive = g.archive.data();
        item.archive_len = static_cast<uint64_t>(g.archive.size());
        inputs.push_back(item);
    }
    narwhal_group_archive_snapshot_request_v1_t req{};
    req.abi_version = NARWHAL_GROUP_ARCHIVE_ABI_VERSION;
    req.record_size = sizeof(req);
    req.flags = 0;
    req.reserved = 0;
    req.groups = inputs.empty() ? nullptr : inputs.data();
    req.group_count = static_cast<uint64_t>(inputs.size());
    req.error_buf = error_buf;
    req.error_capacity = error_capacity;
    req.error_len = error_len;
    return narwhal_group_archive_snapshot_v1(&req, out_token);
}

int32_t replace_model_impl(const ONX_Model& source_model,
                           uint64_t target_snapshot_token,
                           const uint8_t* target_archive,
                           uint64_t target_archive_len,
                           std::unique_ptr<ONX_Model>& out_private_model,
                           uint8_t* refused_object_uuid,
                           uint8_t* error_buf,
                           size_t error_capacity,
                           uint64_t* error_len) {
    const auto groups = extract_groups(source_model);
    const auto objects = extract_objects(source_model);

    std::vector<narwhal_group_archive_group_input_v1_t> g_inputs;
    g_inputs.reserve(groups.size());
    for (const auto& g : groups) {
        narwhal_group_archive_group_input_v1_t item{};
        item.abi_version = NARWHAL_GROUP_ARCHIVE_ABI_VERSION;
        item.record_size = sizeof(item);
        std::memcpy(item.uuid, g.uuid, 16);
        item.index = g.index;
        item.flags = 0;
        item.name = g.name.empty() ? nullptr : reinterpret_cast<const uint8_t*>(g.name.data());
        item.name_len = static_cast<uint64_t>(g.name.size());
        item.archive = g.archive.data();
        item.archive_len = static_cast<uint64_t>(g.archive.size());
        g_inputs.push_back(item);
    }

    std::vector<narwhal_group_archive_object_input_v1_t> o_inputs;
    o_inputs.reserve(objects.size());
    for (const auto& o : objects) {
        narwhal_group_archive_object_input_v1_t item{};
        item.abi_version = NARWHAL_GROUP_ARCHIVE_ABI_VERSION;
        item.record_size = sizeof(item);
        std::memcpy(item.object_uuid, o.uuid, 16);
        item.groups = o.groups.empty() ? nullptr : o.groups.data();
        item.group_count = static_cast<uint64_t>(o.groups.size());
        o_inputs.push_back(item);
    }

    narwhal_group_archive_replace_request_v1_t req{};
    req.abi_version = NARWHAL_GROUP_ARCHIVE_ABI_VERSION;
    req.record_size = sizeof(req);
    req.flags = 0;
    req.reserved = 0;
    req.target_snapshot_token = target_snapshot_token;
    req.target_archive = target_archive;
    req.target_archive_len = target_archive_len;
    req.current_groups = g_inputs.empty() ? nullptr : g_inputs.data();
    req.current_group_count = static_cast<uint64_t>(g_inputs.size());
    req.objects = o_inputs.empty() ? nullptr : o_inputs.data();
    req.object_count = static_cast<uint64_t>(o_inputs.size());
    req.refused_object_uuid = refused_object_uuid;
    req.error_buf = error_buf;
    req.error_capacity = error_capacity;
    req.error_len = error_len;

    uint64_t replace_token = 0;
    const int32_t rc = narwhal_group_archive_replace_v1(&req, &replace_token);
    if (rc != NARWHAL_GROUP_ARCHIVE_OK) {
        return rc;
    }

    struct TokenReleaser {
        uint64_t tok;
        ~TokenReleaser() {
            if (tok != 0) {
                (void)narwhal_group_archive_release_v1(tok);
            }
        }
    } releaser{replace_token};

    const Bytes rep_bytes = read_rust_token_bytes(replace_token);
    const DecodedReplacement decoded = decode_replacement_bytes(rep_bytes.data(), rep_bytes.size());
    out_private_model = clone_model_with_groups(source_model, decoded);
    return NARWHAL_GROUP_ARCHIVE_OK;
}

}  // namespace

extern "C" {

int32_t narwhal_sdk_group_archive_snapshot_3dm_v1(const uint8_t* dm_bytes,
                                                   size_t dm_len,
                                                   uint64_t* out_token,
                                                   uint8_t* error_buf,
                                                   size_t error_capacity,
                                                   uint64_t* error_len) {
    try {
        ON::Begin();
        if (!out_token || (!error_buf && error_capacity > 0)) {
            write_diag_out(error_buf, error_capacity, error_len, "invalid output arguments");
            return NARWHAL_GROUP_ARCHIVE_INVALID;
        }
        const auto model = read_3dm_bytes(dm_bytes, dm_len);
        return snapshot_model_impl(*model, out_token, error_buf, error_capacity, error_len);
    } catch (const std::exception& exc) {
        write_diag_out(error_buf, error_capacity, error_len, exc.what());
        return NARWHAL_GROUP_ARCHIVE_INTERNAL;
    } catch (...) {
        write_diag_out(error_buf, error_capacity, error_len, "C++ exception in snapshot");
        return NARWHAL_GROUP_ARCHIVE_PANIC;
    }
}

int32_t narwhal_sdk_group_archive_replace_3dm_v1(const uint8_t* source_dm_bytes,
                                                  size_t source_dm_len,
                                                  uint64_t target_snapshot_token,
                                                  const uint8_t* target_archive,
                                                  uint64_t target_archive_len,
                                                  uint8_t* out_dm_bytes,
                                                  size_t out_dm_capacity,
                                                  uint64_t* out_dm_len,
                                                  uint8_t* refused_object_uuid,
                                                  uint8_t* error_buf,
                                                  size_t error_capacity,
                                                  uint64_t* error_len) {
    try {
        ON::Begin();
        if ((!out_dm_bytes && out_dm_capacity > 0) || (!error_buf && error_capacity > 0)) {
            write_diag_out(error_buf, error_capacity, error_len, "invalid output arguments");
            return NARWHAL_GROUP_ARCHIVE_INVALID;
        }
        const auto source_model = read_3dm_bytes(source_dm_bytes, source_dm_len);
        std::unique_ptr<ONX_Model> private_model;
        const int32_t rc = replace_model_impl(*source_model,
                                              target_snapshot_token,
                                              target_archive,
                                              target_archive_len,
                                              private_model,
                                              refused_object_uuid,
                                              error_buf,
                                              error_capacity,
                                              error_len);
        if (rc != NARWHAL_GROUP_ARCHIVE_OK) {
            return rc;
        }
        const Bytes out_bytes = write_3dm_bytes(*private_model);
        if (out_dm_len) {
            *out_dm_len = static_cast<uint64_t>(out_bytes.size());
        }
        if (out_bytes.size() > out_dm_capacity) {
            return NARWHAL_GROUP_ARCHIVE_LIMIT;
        }
        if (!out_bytes.empty() && out_dm_bytes) {
            std::memcpy(out_dm_bytes, out_bytes.data(), out_bytes.size());
        }
        return NARWHAL_GROUP_ARCHIVE_OK;
    } catch (const std::exception& exc) {
        write_diag_out(error_buf, error_capacity, error_len, exc.what());
        return NARWHAL_GROUP_ARCHIVE_INTERNAL;
    } catch (...) {
        write_diag_out(error_buf, error_capacity, error_len, "C++ exception in replace");
        return NARWHAL_GROUP_ARCHIVE_PANIC;
    }
}

int32_t narwhal_sdk_group_archive_self_test_v1(void) {
    try {
        ON::Begin();
        if (narwhal_group_archive_abi() != NARWHAL_GROUP_ARCHIVE_ABI_VERSION) {
            return __LINE__;
        }

        const ON_UUID uuid_g0 = ON_UuidFromString("11111111-0000-4000-8000-000000000001");
        const ON_UUID uuid_g1 = ON_UuidFromString("11111111-0000-4000-8000-000000000002");
        const ON_UUID uuid_g = ON_UuidFromString("aabbccdd-0000-4000-8000-000000000010");
        const ON_UUID uuid_a = ON_UuidFromString("00000000-0000-4000-8000-00000000000a");
        const ON_UUID uuid_b = ON_UuidFromString("00000000-0000-4000-8000-00000000000b");
        const ON_UUID uuid_c = ON_UuidFromString("00000000-0000-4000-8000-00000000000c");
        const ON_UUID uuid_d = ON_UuidFromString("00000000-0000-4000-8000-00000000000d");

        // 1. Build real ONX_Model snapshot fixture: G0(idx 0), deleted slot 1, G(idx 2, k=v),
        //    A/B members [2], C members [].
        ONX_Model snap_model;
        {
            auto g0 = std::make_unique<ON_Group>();
            g0->SetId(uuid_g0);
            g0->SetName(L"G0");
            if (snap_model.AddModelComponentForExperts(g0.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            g0.release();

            auto g1 = std::make_unique<ON_Group>();
            g1->SetId(uuid_g1);
            g1->SetName(L"Deleted1");
            if (snap_model.AddModelComponentForExperts(g1.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            g1.release();

            auto g = std::make_unique<ON_Group>();
            g->SetId(uuid_g);
            g->SetName(L"G");
            if (!g->SetUserString(L"k", L"v")) {
                return __LINE__;
            }
            if (snap_model.AddModelComponentForExperts(g.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            g.release();

            if (snap_model.RemoveModelComponent(ON_ModelComponent::Type::Group, uuid_g1).IsEmpty()) {
                return __LINE__;
            }

            const auto add_pt = [&](const ON_UUID& id, const std::vector<int>& groups,
                                    double x) -> bool {
                auto pt = std::make_unique<ON_Point>(ON_3dPoint(x, 0.0, 0.0));
                auto attrs = std::make_unique<ON_3dmObjectAttributes>();
                attrs->m_uuid = id;
                for (int gi : groups) {
                    attrs->AddToGroup(gi);
                }
                auto comp = std::unique_ptr<ON_ModelGeometryComponent>(
                    ON_ModelGeometryComponent::CreateForExperts(
                        true, pt.get(), true, attrs.get(), nullptr));
                if (!comp) {
                    return false;
                }
                pt.release();
                attrs.release();
                if (snap_model.AddModelComponentForExperts(comp.get(), true, false, false)
                        .IsEmpty()) {
                    return false;
                }
                comp.release();
                return true;
            };
            if (!add_pt(uuid_a, {2}, 1.0) || !add_pt(uuid_b, {2}, 2.0) ||
                !add_pt(uuid_c, {}, 3.0)) {
                return __LINE__;
            }
        }

        uint64_t snap_tok = 0;
        if (snapshot_model_impl(snap_model, &snap_tok, nullptr, 0, nullptr) !=
            NARWHAL_GROUP_ARCHIVE_OK) {
            return __LINE__;
        }
        struct SnapReleaser {
            uint64_t tok;
            ~SnapReleaser() {
                if (tok != 0) {
                    (void)narwhal_group_archive_release_v1(tok);
                }
            }
        } snap_guard{snap_tok};

        // 2. Build mutated current model: G compacted to index 0 with stale usertext, A/B at [0], C [].
        ONX_Model current_model;
        {
            auto g = std::make_unique<ON_Group>();
            g->SetId(uuid_g);
            g->SetName(L"G-mutated");
            if (!g->SetUserString(L"k", L"stale")) {
                return __LINE__;
            }
            if (current_model.AddModelComponentForExperts(g.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            g.release();

            const auto add_pt = [&](const ON_UUID& id, const std::vector<int>& groups,
                                    double x) -> bool {
                auto pt = std::make_unique<ON_Point>(ON_3dPoint(x, 0.0, 0.0));
                auto attrs = std::make_unique<ON_3dmObjectAttributes>();
                attrs->m_uuid = id;
                for (int gi : groups) {
                    attrs->AddToGroup(gi);
                }
                auto comp = std::unique_ptr<ON_ModelGeometryComponent>(
                    ON_ModelGeometryComponent::CreateForExperts(
                        true, pt.get(), true, attrs.get(), nullptr));
                if (!comp) {
                    return false;
                }
                pt.release();
                attrs.release();
                if (current_model.AddModelComponentForExperts(comp.get(), true, false, false)
                        .IsEmpty()) {
                    return false;
                }
                comp.release();
                return true;
            };
            if (!add_pt(uuid_a, {0}, 1.0) || !add_pt(uuid_b, {0}, 2.0) ||
                !add_pt(uuid_c, {}, 3.0)) {
                return __LINE__;
            }
        }

        // 2a. Verify sparse index-2 restoration (deleted slot 1) on private ONX_Model.
        std::unique_ptr<ONX_Model> sparse_private;
        if (replace_model_impl(current_model,
                               snap_tok,
                               nullptr,
                               0,
                               sparse_private,
                               nullptr,
                               nullptr,
                               0,
                               nullptr) != NARWHAL_GROUP_ARCHIVE_OK ||
            !sparse_private) {
            return __LINE__;
        }
        {
            const auto g_ref =
                sparse_private->ComponentFromId(ON_ModelComponent::Type::Group, uuid_g);
            const auto* restored_g = ON_Group::Cast(g_ref.ModelComponent());
            if (!restored_g || restored_g->Index() != 2 || restored_g->Id() != uuid_g) {
                return __LINE__;
            }
            if (!ON_wString::EqualOrdinal(restored_g->Name(), L"G", false)) {
                return __LINE__;
            }
            ON_wString val;
            if (!restored_g->GetUserString(L"k", val) ||
                !ON_wString::EqualOrdinal(val, L"v", false)) {
                return __LINE__;
            }
            if (!sparse_private->ComponentFromIndex(ON_ModelComponent::Type::Group, 1).IsEmpty()) {
                return __LINE__;
            }
            const auto check_sparse_obj = [&](const ON_UUID& id,
                                              const std::vector<int>& expected) -> bool {
                const auto ref =
                    sparse_private->ComponentFromId(ON_ModelComponent::Type::ModelGeometry, id);
                const auto* comp =
                    dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
                if (!comp || !comp->Attributes(nullptr)) {
                    return false;
                }
                const auto* a = comp->Attributes(nullptr);
                if (static_cast<size_t>(a->GroupCount()) != expected.size()) {
                    return false;
                }
                for (size_t i = 0; i < expected.size(); ++i) {
                    if (a->GroupList()[i] != expected[i]) {
                        return false;
                    }
                }
                return true;
            };
            if (!check_sparse_obj(uuid_a, {2}) || !check_sparse_obj(uuid_b, {2}) ||
                !check_sparse_obj(uuid_c, {})) {
                return __LINE__;
            }
        }

        // 2b. Verify .3dm archive byte boundary + independent ONX_Model::Read reopen
        //     (ONX_Model::Write compacts deleted slots on disk; active G preserves UUID/name/k=v/members).
        const Bytes current_3dm = write_3dm_bytes(current_model);
        uint64_t out_len = 0;
        Bytes restored_3dm(current_3dm.size() + 65536u, 0);
        if (narwhal_sdk_group_archive_replace_3dm_v1(current_3dm.data(),
                                                     current_3dm.size(),
                                                     snap_tok,
                                                     nullptr,
                                                     0,
                                                     restored_3dm.data(),
                                                     restored_3dm.size(),
                                                     &out_len,
                                                     nullptr,
                                                     nullptr,
                                                     0,
                                                     nullptr) != NARWHAL_GROUP_ARCHIVE_OK) {
            return __LINE__;
        }
        restored_3dm.resize(static_cast<size_t>(out_len));

        const auto reopened = read_3dm_bytes(restored_3dm.data(), restored_3dm.size());
        const auto g_ref = reopened->ComponentFromId(ON_ModelComponent::Type::Group, uuid_g);
        const auto* reopened_g = ON_Group::Cast(g_ref.ModelComponent());
        if (!reopened_g || reopened_g->Index() < 0 || reopened_g->Id() != uuid_g) {
            return __LINE__;
        }
        if (!ON_wString::EqualOrdinal(reopened_g->Name(), L"G", false)) {
            return __LINE__;
        }
        ON_wString val;
        if (!reopened_g->GetUserString(L"k", val) || !ON_wString::EqualOrdinal(val, L"v", false)) {
            return __LINE__;
        }
        const int reopened_g_idx = reopened_g->Index();

        const auto check_obj = [&](const ON_UUID& id, const std::vector<int>& expected) -> bool {
            const auto ref = reopened->ComponentFromId(ON_ModelComponent::Type::ModelGeometry, id);
            const auto* comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!comp || !comp->Attributes(nullptr)) {
                return false;
            }
            const auto* a = comp->Attributes(nullptr);
            if (static_cast<size_t>(a->GroupCount()) != expected.size()) {
                return false;
            }
            for (size_t i = 0; i < expected.size(); ++i) {
                if (a->GroupList()[i] != expected[i]) {
                    return false;
                }
            }
            return true;
        };
        if (!check_obj(uuid_a, {reopened_g_idx}) || !check_obj(uuid_b, {reopened_g_idx}) ||
            !check_obj(uuid_c, {})) {
            return __LINE__;
        }

        // 3. Missing referenced group refusal names object UUID and writes no replacement.
        {
            ONX_Model bad_model;
            auto pt = std::make_unique<ON_Point>(ON_3dPoint(0.0, 0.0, 0.0));
            auto attrs = std::make_unique<ON_3dmObjectAttributes>();
            attrs->m_uuid = uuid_d;
            attrs->AddToGroup(9);
            auto comp = std::unique_ptr<ON_ModelGeometryComponent>(
                ON_ModelGeometryComponent::CreateForExperts(
                    true, pt.get(), true, attrs.get(), nullptr));
            if (!comp) {
                return __LINE__;
            }
            pt.release();
            attrs.release();
            if (bad_model.AddModelComponentForExperts(comp.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            comp.release();

            const Bytes bad_3dm = write_3dm_bytes(bad_model);
            uint8_t refused[16] = {};
            uint64_t bad_out_len = 777;
            Bytes out_sentinel(128, 0x5Au);
            const int32_t rc = narwhal_sdk_group_archive_replace_3dm_v1(bad_3dm.data(),
                                                                        bad_3dm.size(),
                                                                        snap_tok,
                                                                        nullptr,
                                                                        0,
                                                                        out_sentinel.data(),
                                                                        out_sentinel.size(),
                                                                        &bad_out_len,
                                                                        refused,
                                                                        nullptr,
                                                                        0,
                                                                        nullptr);
            if (rc != NARWHAL_GROUP_ARCHIVE_DANGLING_GROUP || bad_out_len != 777) {
                return __LINE__;
            }
            uint8_t expected_d[16];
            uuid_to_bytes(uuid_d, expected_d);
            if (std::memcmp(refused, expected_d, 16) != 0) {
                return __LINE__;
            }
            for (uint8_t b : out_sentinel) {
                if (b != 0x5Au) {
                    return __LINE__;
                }
            }
        }

        // 4. Stale / release lifecycle verification.
        snap_guard.tok = 0;
        if (narwhal_group_archive_release_v1(snap_tok) != NARWHAL_GROUP_ARCHIVE_OK) {
            return __LINE__;
        }
        if (narwhal_group_archive_release_v1(snap_tok) != NARWHAL_GROUP_ARCHIVE_ABSENT) {
            return __LINE__;
        }
        if (narwhal_group_archive_read_v1(snap_tok, nullptr, 0) !=
            -static_cast<int64_t>(NARWHAL_GROUP_ARCHIVE_ABSENT)) {
            return __LINE__;
        }
        return 0;
    } catch (...) {
        return -1;
    }
}

}  // extern "C"
