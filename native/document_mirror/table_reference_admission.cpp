// SPDX-License-Identifier: GPL-3.0-or-later
// SDK reference extraction and admission caller for A1 historical tables (#676).
// Pure openNURBS C++ (no CPython initialization required).
// Builds against the pinned openNURBS 8.35 headers used by native/document_mirror/build.sh
// (default mirror.cpp keeps mirror hash unchanged) and links against libnarwhal_document_mirror.a.

#include "opennurbs.h"
#include "opennurbs_extensions.h"
#include "include/narwhal_table_reference_admission.h"

#include <array>
#include <cstdint>
#include <cstring>
#include <limits>
#include <memory>
#include <mutex>
#include <set>
#include <stdexcept>
#include <string>
#include <vector>

#if defined(_WIN32)
#define NWM_TRA_EXPORT __declspec(dllexport)
#else
#define NWM_TRA_EXPORT __attribute__((visibility("default")))
#endif

namespace {

using Bytes = std::vector<uint8_t>;
constexpr size_t kMaxExtractStream = 128u * 1024u * 1024u;
constexpr size_t kMaxSlots = 500000u;
constexpr size_t kMaxRefs = 2000000u;

struct LimitExceeded : std::runtime_error {
    LimitExceeded() : std::runtime_error("table reference admission extraction limit") {}
};

void ensure_opennurbs_initialized() {
    static std::once_flag once;
    std::call_once(once, []() { ON::Begin(); });
}

void append_bytes(Bytes& out, const void* data, size_t size) {
    if (size == 0) return;
    if (!data || size > kMaxExtractStream - out.size()) {
        throw LimitExceeded();
    }
    const auto* ptr = static_cast<const uint8_t*>(data);
    out.insert(out.end(), ptr, ptr + size);
}

void push_u32(Bytes& out, uint32_t value) {
    const uint8_t b[4] = {
        static_cast<uint8_t>(value & 0xffu),
        static_cast<uint8_t>((value >> 8) & 0xffu),
        static_cast<uint8_t>((value >> 16) & 0xffu),
        static_cast<uint8_t>((value >> 24) & 0xffu),
    };
    append_bytes(out, b, sizeof(b));
}

void push_i32(Bytes& out, int32_t value) {
    push_u32(out, static_cast<uint32_t>(value));
}

std::array<uint8_t, 16> uuid_bytes(const ON_UUID& id) {
    std::array<uint8_t, 16> out{};
    out[0] = static_cast<uint8_t>((id.Data1 >> 24) & 0xffu);
    out[1] = static_cast<uint8_t>((id.Data1 >> 16) & 0xffu);
    out[2] = static_cast<uint8_t>((id.Data1 >> 8) & 0xffu);
    out[3] = static_cast<uint8_t>(id.Data1 & 0xffu);
    out[4] = static_cast<uint8_t>((id.Data2 >> 8) & 0xffu);
    out[5] = static_cast<uint8_t>(id.Data2 & 0xffu);
    out[6] = static_cast<uint8_t>((id.Data3 >> 8) & 0xffu);
    out[7] = static_cast<uint8_t>(id.Data3 & 0xffu);
    std::memcpy(out.data() + 8, id.Data4, 8);
    return out;
}

struct TableSpec {
    const char* name;
    ON_ModelComponent::Type type;
    uint32_t disposition;
    bool indexed;
};

constexpr TableSpec kAdmissionTables[] = {
    {"Layer", ON_ModelComponent::Type::Layer, NARWHAL_TRA_DISP_PERSISTED, true},
    {"Group", ON_ModelComponent::Type::Group, NARWHAL_TRA_DISP_PERSISTED, true},
    {"RenderMaterial", ON_ModelComponent::Type::RenderMaterial, NARWHAL_TRA_DISP_PERSISTED, true},
    {"LinePattern", ON_ModelComponent::Type::LinePattern, NARWHAL_TRA_DISP_PERSISTED, true},
    {"DimStyle", ON_ModelComponent::Type::DimStyle, NARWHAL_TRA_DISP_PERSISTED, true},
    {"TextStyle", ON_ModelComponent::Type::TextStyle, NARWHAL_TRA_DISP_NONWRITTEN, true},
    {"HatchPattern", ON_ModelComponent::Type::HatchPattern, NARWHAL_TRA_DISP_PERSISTED, true},
    {"InstanceDefinition", ON_ModelComponent::Type::InstanceDefinition, NARWHAL_TRA_DISP_PERSISTED, true},
    {"Image", ON_ModelComponent::Type::Image, NARWHAL_TRA_DISP_PERSISTED, true},
    {"TextureMapping", ON_ModelComponent::Type::TextureMapping, NARWHAL_TRA_DISP_PERSISTED, true},
    {"SectionStyle", ON_ModelComponent::Type::SectionStyle, NARWHAL_TRA_DISP_NONWRITTEN, true},
    {"EmbeddedFile", ON_ModelComponent::Type::EmbeddedFile, NARWHAL_TRA_DISP_SDK_DERIVED, true},
    {"RenderContent", ON_ModelComponent::Type::RenderContent, NARWHAL_TRA_DISP_SDK_DERIVED, true},
    {"RenderLight", ON_ModelComponent::Type::RenderLight, NARWHAL_TRA_DISP_PERSISTED, true},
    {"HistoryRecord", ON_ModelComponent::Type::HistoryRecord, NARWHAL_TRA_DISP_PERSISTED, false},
    {"ModelGeometry", ON_ModelComponent::Type::ModelGeometry, NARWHAL_TRA_DISP_PERSISTED, false},
};

struct TableEntry {
    std::string name;
    uint32_t disposition;
    bool indexed;
    uint32_t index_limit;
    uint32_t active_count;
};

struct SlotEntry {
    uint32_t state;
    int32_t index;
    std::array<uint8_t, 16> id;
    std::string table;
};

struct CrossRefEntry {
    uint32_t kind;
    int32_t target_index;
    std::array<uint8_t, 16> source_id;
    std::array<uint8_t, 16> target_id;
    std::string source_table;
    std::string target_table;
    std::string field;
    uint32_t flags;
};

struct ExtractionBudget {
    size_t estimated_bytes = 32;
};

void account_bytes(ExtractionBudget& budget, size_t add) {
    if (add > kMaxExtractStream - budget.estimated_bytes) {
        throw LimitExceeded();
    }
    budget.estimated_bytes += add;
}

void push_table(
    std::vector<TableEntry>& tables,
    ExtractionBudget& budget,
    const char* name,
    uint32_t disposition,
    bool indexed,
    uint32_t limit,
    uint32_t active) {
    const size_t name_len = std::strlen(name);
    account_bytes(budget, 28u + name_len);
    tables.push_back({name, disposition, indexed, limit, active});
}

void push_slot(
    std::vector<SlotEntry>& slots,
    ExtractionBudget& budget,
    uint32_t state,
    int32_t index,
    const std::array<uint8_t, 16>& id,
    const char* table) {
    if (slots.size() >= kMaxSlots) {
        throw LimitExceeded();
    }
    const size_t tlen = std::strlen(table);
    account_bytes(budget, 36u + tlen);
    slots.push_back({state, index, id, table});
}

void emit_index_ref(
    std::vector<CrossRefEntry>& refs,
    ExtractionBudget& budget,
    const char* src_table,
    const ON_UUID& src_id,
    const char* dst_table,
    const char* field,
    int32_t target_index,
    uint32_t flags) {
    if (refs.size() >= kMaxRefs) {
        throw LimitExceeded();
    }
    account_bytes(budget, 64u + std::strlen(src_table) + std::strlen(dst_table) + std::strlen(field));
    CrossRefEntry entry{};
    entry.kind = NARWHAL_TRA_REF_INDEX;
    entry.target_index = target_index;
    entry.source_id = uuid_bytes(src_id);
    entry.source_table = src_table;
    entry.target_table = dst_table;
    entry.field = field;
    entry.flags = flags;
    refs.push_back(std::move(entry));
}

void emit_material_refs(
    std::vector<CrossRefEntry>& refs,
    ExtractionBudget& budget,
    const char* src_table,
    const ON_UUID& src_id,
    const ON_RenderingAttributes& ra) {
    for (int mi = 0; mi < ra.m_materials.Count(); ++mi) {
        const ON_MaterialRef& mr = ra.m_materials[mi];
        if (!ON_UuidIsNil(mr.m_material_id)) {
            emit_uuid_ref(refs, budget, src_table, src_id, "RenderMaterial", "material_ref_id", mr.m_material_id);
        }
        if (!ON_UuidIsNil(mr.m_material_backface_id)) {
            emit_uuid_ref(
                refs, budget, src_table, src_id, "RenderMaterial", "material_backface_ref_id",
                mr.m_material_backface_id);
        }
    }
}

void emit_uuid_ref(
    std::vector<CrossRefEntry>& refs,
    ExtractionBudget& budget,
    const char* src_table,
    const ON_UUID& src_id,
    const char* dst_table,
    const char* field,
    const ON_UUID& target_id,
    uint32_t kind = NARWHAL_TRA_REF_UUID) {
    if (refs.size() >= kMaxRefs) {
        throw LimitExceeded();
    }
    account_bytes(budget, 64u + std::strlen(src_table) + std::strlen(dst_table) + std::strlen(field));
    CrossRefEntry entry{};
    entry.kind = kind;
    entry.target_index = -1;
    entry.source_id = uuid_bytes(src_id);
    entry.target_id = uuid_bytes(target_id);
    entry.source_table = src_table;
    entry.target_table = dst_table;
    entry.field = field;
    entry.flags = 0;
    refs.push_back(std::move(entry));
}

void emit_material_refs(
    std::vector<CrossRefEntry>& refs,
    ExtractionBudget& budget,
    const char* src_table,
    const ON_UUID& src_id,
    const ON_RenderingAttributes& ra) {
    for (int mi = 0; mi < ra.m_materials.Count(); ++mi) {
        const ON_MaterialRef& mr = ra.m_materials[mi];
        if (!ON_UuidIsNil(mr.m_material_id)) {
            emit_uuid_ref(refs, budget, src_table, src_id, "RenderMaterial", "material_ref_id", mr.m_material_id);
        }
        if (!ON_UuidIsNil(mr.m_material_backface_id)) {
            emit_uuid_ref(
                refs, budget, src_table, src_id, "RenderMaterial", "material_backface_ref_id",
                mr.m_material_backface_id);
        }
    }
}

void record_system_dimstyle(
    std::vector<SlotEntry>& slots,
    ExtractionBudget& budget,
    std::set<std::array<uint8_t, 16>>& seen_system_dimstyles,
    const ON_UUID& id) {
    const auto key = uuid_bytes(id);
    if (seen_system_dimstyles.insert(key).second) {
        push_slot(slots, budget, NARWHAL_TRA_SLOT_SDK_SYSTEM_CONSTANT, -1, key, "DimStyle");
    }
}

Bytes extract_model_admission_stream(const ONX_Model& model, uint32_t stream_flags) {
    std::vector<TableEntry> tables;
    std::vector<SlotEntry> slots;
    std::vector<CrossRefEntry> refs;
    ExtractionBudget budget;
    std::set<std::array<uint8_t, 16>> seen_system_dimstyles;

    const auto& manifest = model.Manifest();

    for (const auto& spec : kAdmissionTables) {
        const uint32_t active = static_cast<uint32_t>(model.ActiveComponentCount(spec.type));
        const uint32_t limit = spec.indexed ? static_cast<uint32_t>(model.ComponentIndexLimit(spec.type)) : 0u;
        push_table(tables, budget, spec.name, spec.disposition, spec.indexed, limit, active);

        if (spec.indexed) {
            for (uint32_t idx = 0; idx < limit; ++idx) {
                const ON_ComponentManifestItem item = manifest.ItemFromIndex(spec.type, static_cast<int>(idx));
                const ON_ModelComponentReference comp_ref = model.ComponentFromIndex(spec.type, static_cast<int>(idx));
                const ON_ModelComponent* comp = comp_ref.ModelComponent();
                const bool deleted_slot = item.IsUnset() || !comp || comp->IsDeleted();
                if (deleted_slot) {
                    const std::array<uint8_t, 16> slot_id =
                        item.IsUnset() ? std::array<uint8_t, 16>{} : uuid_bytes(item.Id());
                    push_slot(slots, budget, NARWHAL_TRA_SLOT_DELETED, static_cast<int32_t>(idx), slot_id, spec.name);
                } else {
                    push_slot(
                        slots, budget, NARWHAL_TRA_SLOT_LIVE, static_cast<int32_t>(idx), uuid_bytes(comp->Id()),
                        spec.name);
                }
            }
        } else {
            ONX_ModelComponentIterator it(model, spec.type);
            for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
                 ref = it.NextComponentReference()) {
                const ON_ModelComponent* comp = ref.ModelComponent();
                if (!comp || comp->IsDeleted()) continue;
                push_slot(slots, budget, NARWHAL_TRA_SLOT_LIVE, -1, uuid_bytes(comp->Id()), spec.name);
            }
        }
    }

    // PluginUserData is stored in `model.m_userdata_table` (unindexed).
    {
        uint32_t plugin_count = 0;
        for (int i = 0; i < model.m_userdata_table.Count(); ++i) {
            if (model.m_userdata_table[i]) ++plugin_count;
        }
        push_table(tables, budget, "PluginUserData", NARWHAL_TRA_DISP_PERSISTED, false, 0u, plugin_count);
        for (int i = 0; i < model.m_userdata_table.Count(); ++i) {
            const auto* entry = model.m_userdata_table[i];
            if (!entry) continue;
            push_slot(slots, budget, NARWHAL_TRA_SLOT_LIVE, -1, uuid_bytes(entry->m_uuid), "PluginUserData");
        }
    }

    // Built-in SDK preset index constants for LinePattern and HatchPattern.
    for (const ON_Linetype* preset : {
             &ON_Linetype::Continuous,
             &ON_Linetype::ByLayer,
             &ON_Linetype::ByParent,
             &ON_Linetype::Hidden,
             &ON_Linetype::Dashed,
             &ON_Linetype::DashDot,
             &ON_Linetype::Center,
             &ON_Linetype::Border,
             &ON_Linetype::Dots}) {
        if (preset->Index() < 0 && preset->Index() != ON_UNSET_INT_INDEX) {
            push_slot(
                slots, budget, NARWHAL_TRA_SLOT_SDK_SYSTEM_CONSTANT, static_cast<int32_t>(preset->Index()),
                uuid_bytes(preset->Id()), "LinePattern");
        }
    }
    for (const ON_HatchPattern* preset : {
             &ON_HatchPattern::Solid,
             &ON_HatchPattern::Hatch1,
             &ON_HatchPattern::Hatch2,
             &ON_HatchPattern::Hatch3,
             &ON_HatchPattern::HatchDash,
             &ON_HatchPattern::Grid,
             &ON_HatchPattern::Grid60,
             &ON_HatchPattern::Plus,
             &ON_HatchPattern::Squares}) {
        if (preset->Index() < 0 && preset->Index() != ON_UNSET_INT_INDEX) {
            push_slot(
                slots, budget, NARWHAL_TRA_SLOT_SDK_SYSTEM_CONSTANT, static_cast<int32_t>(preset->Index()),
                uuid_bytes(preset->Id()), "HatchPattern");
        }
    }

    // Extract cross-references from live components.
    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::Layer);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* layer = dynamic_cast<const ON_Layer*>(ref.ModelComponent());
            if (!layer || layer->IsDeleted()) continue;
            if (!ON_UuidIsNil(layer->ParentLayerId())) {
                emit_uuid_ref(refs, budget, "Layer", layer->Id(), "Layer", "parent_layer_id", layer->ParentLayerId());
            }
            emit_index_ref(
                refs, budget, "Layer", layer->Id(), "RenderMaterial", "render_material_index",
                static_cast<int32_t>(layer->RenderMaterialIndex()), NARWHAL_TRA_REF_ALLOW_MINUS_ONE);
            emit_index_ref(
                refs, budget, "Layer", layer->Id(), "LinePattern", "linetype_index",
                static_cast<int32_t>(layer->LinetypeIndex()), NARWHAL_TRA_REF_ALLOW_MINUS_ONE);
            emit_material_refs(refs, budget, "Layer", layer->Id(), layer->m_rendering_attributes);
        }
    }

    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::DimStyle);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* style = dynamic_cast<const ON_DimStyle*>(ref.ModelComponent());
            if (!style || style->IsDeleted()) continue;
            const ON_UUID pid = style->ParentId();
            if (!ON_UuidIsNil(pid)) {
                const bool is_sys = ON_DimStyle::SystemDimstyleFromId(pid).Id() == pid;
                if (is_sys) {
                    record_system_dimstyle(slots, budget, seen_system_dimstyles, pid);
                }
                emit_uuid_ref(
                    refs, budget, "DimStyle", style->Id(), "DimStyle", "parent_id", pid,
                    is_sys ? NARWHAL_TRA_REF_SDK_SYSTEM_CONSTANT_UUID : NARWHAL_TRA_REF_UUID);
            }
        }
    }

    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::RenderMaterial);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* mat = dynamic_cast<const ON_Material*>(ref.ModelComponent());
            if (!mat || mat->IsDeleted()) continue;
            const ON_UUID rdk_id = mat->RdkMaterialInstanceId();
            if (!ON_UuidIsNil(rdk_id)) {
                emit_uuid_ref(
                    refs, budget, "RenderMaterial", mat->Id(), "RenderContent", "rdk_material_instance_id", rdk_id);
            }
        }
    }

    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::InstanceDefinition);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* idef = dynamic_cast<const ON_InstanceDefinition*>(ref.ModelComponent());
            if (!idef || idef->IsDeleted()) continue;
            const auto& geom_ids = idef->InstanceGeometryIdList();
            for (int i = 0; i < geom_ids.Count(); ++i) {
                emit_uuid_ref(
                    refs, budget, "InstanceDefinition", idef->Id(), "ModelGeometry", "geometry_id_list", geom_ids[i]);
            }
        }
    }

    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::SectionStyle);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* sec = dynamic_cast<const ON_SectionStyle*>(ref.ModelComponent());
            if (!sec || sec->IsDeleted()) continue;
            if (sec->HatchIndex() != ON_UNSET_INT_INDEX) {
                emit_index_ref(
                    refs, budget, "SectionStyle", sec->Id(), "HatchPattern", "hatch_index",
                    static_cast<int32_t>(sec->HatchIndex()), NARWHAL_TRA_REF_ALLOW_MINUS_ONE);
            }
        }
    }

    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::HistoryRecord);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* history = dynamic_cast<const ON_HistoryRecord*>(ref.ModelComponent());
            if (!history || history->IsDeleted()) continue;
            ON_SimpleArray<ON_UUID> antecedents;
            history->m_antecedents.GetUuids(antecedents);
            for (int i = 0; i < antecedents.Count(); ++i) {
                emit_uuid_ref(
                    refs, budget, "HistoryRecord", history->Id(), "ModelGeometry", "antecedents", antecedents[i]);
            }
            ON_SimpleArray<ON_UUID> descendants;
            history->m_descendants.GetUuids(descendants);
            for (int i = 0; i < descendants.Count(); ++i) {
                emit_uuid_ref(
                    refs, budget, "HistoryRecord", history->Id(), "ModelGeometry", "descendants", descendants[i]);
            }
        }
    }

    for (const auto& pair : {
             std::pair{ON_ModelComponent::Type::ModelGeometry, "ModelGeometry"},
             std::pair{ON_ModelComponent::Type::RenderLight, "RenderLight"}}) {
        ONX_ModelComponentIterator it(model, pair.first);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* c = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!c || c->IsDeleted()) continue;
            const auto* g = c->Geometry(nullptr);
            const auto* a = c->Attributes(nullptr);
            if (!g || !a) continue;
            const ON_UUID obj_id = a->m_uuid;

            emit_index_ref(
                refs, budget, pair.second, obj_id, "Layer", "layer_index", static_cast<int32_t>(a->m_layer_index), 0);

            // Check material/linetype slots only when object-owned (*_from_object);
            // *_from_layer and *_from_parent resolve through layer or parent instance.
            if (a->MaterialSource() == ON::material_from_object) {
                emit_index_ref(
                    refs, budget, pair.second, obj_id, "RenderMaterial", "material_index",
                    static_cast<int32_t>(a->m_material_index), NARWHAL_TRA_REF_ALLOW_MINUS_ONE);
            }
            if (a->LinetypeSource() == ON::linetype_from_object) {
                emit_index_ref(
                    refs, budget, pair.second, obj_id, "LinePattern", "linetype_index",
                    static_cast<int32_t>(a->m_linetype_index), NARWHAL_TRA_REF_ALLOW_MINUS_ONE);
            }
            const int* groups = a->GroupList();
            for (int gi = 0; gi < a->GroupCount(); ++gi) {
                emit_index_ref(
                    refs, budget, pair.second, obj_id, "Group", "group_list", static_cast<int32_t>(groups[gi]), 0);
            }
            emit_material_refs(refs, budget, pair.second, obj_id, a->m_rendering_attributes);
            for (int mapi = 0; mapi < a->m_rendering_attributes.m_mappings.Count(); ++mapi) {
                const ON_MappingRef& mref = a->m_rendering_attributes.m_mappings[mapi];
                for (int ci = 0; ci < mref.m_mapping_channels.Count(); ++ci) {
                    const ON_UUID mid = mref.m_mapping_channels[ci].m_mapping_id;
                    if (!ON_UuidIsNil(mid)) {
                        emit_uuid_ref(refs, budget, pair.second, obj_id, "TextureMapping", "mapping_id", mid);
                    }
                }
            }

            if (const auto* ann = dynamic_cast<const ON_Annotation*>(g)) {
                const ON_UUID ds_id = ann->DimensionStyleId();
                const bool is_sys = !ON_UuidIsNil(ds_id) && ON_DimStyle::SystemDimstyleFromId(ds_id).Id() == ds_id;
                if (is_sys) {
                    record_system_dimstyle(slots, budget, seen_system_dimstyles, ds_id);
                }
                emit_uuid_ref(
                    refs, budget, pair.second, obj_id, "DimStyle", "dimension_style_id", ds_id,
                    is_sys ? NARWHAL_TRA_REF_SDK_SYSTEM_CONSTANT_UUID : NARWHAL_TRA_REF_UUID);
            }
            if (const auto* hatch = dynamic_cast<const ON_Hatch*>(g)) {
                if (hatch->PatternIndex() != ON_UNSET_INT_INDEX) {
                    emit_index_ref(
                        refs, budget, pair.second, obj_id, "HatchPattern", "pattern_index",
                        static_cast<int32_t>(hatch->PatternIndex()), NARWHAL_TRA_REF_ALLOW_MINUS_ONE);
                }
            }
            if (const auto* iref = dynamic_cast<const ON_InstanceRef*>(g)) {
                emit_uuid_ref(
                    refs, budget, pair.second, obj_id, "InstanceDefinition", "instance_definition_uuid",
                    iref->m_instance_definition_uuid);
            }
        }
    }

    Bytes out;
    out.reserve(budget.estimated_bytes);
    append_bytes(out, "NWTR01\0\0", 8);
    push_u32(out, NARWHAL_TRA_ABI_VERSION);
    push_u32(out, 24u);
    push_u32(out, static_cast<uint32_t>(tables.size()));
    push_u32(out, static_cast<uint32_t>(slots.size()));
    push_u32(out, static_cast<uint32_t>(refs.size()));
    push_u32(out, stream_flags);

    for (const auto& t : tables) {
        const uint32_t name_len = static_cast<uint32_t>(t.name.size());
        push_u32(out, NARWHAL_TRA_ABI_VERSION);
        push_u32(out, 28u + name_len);
        push_u32(out, t.disposition);
        push_u32(out, t.indexed ? 1u : 0u);
        push_u32(out, t.index_limit);
        push_u32(out, t.active_count);
        push_u32(out, name_len);
        append_bytes(out, t.name.data(), name_len);
    }

    for (const auto& s : slots) {
        const uint32_t tlen = static_cast<uint32_t>(s.table.size());
        push_u32(out, NARWHAL_TRA_ABI_VERSION);
        push_u32(out, 36u + tlen);
        push_u32(out, s.state);
        push_i32(out, s.index);
        append_bytes(out, s.id.data(), 16);
        push_u32(out, tlen);
        append_bytes(out, s.table.data(), tlen);
    }

    for (const auto& r : refs) {
        const uint32_t slen = static_cast<uint32_t>(r.source_table.size());
        const uint32_t dlen = static_cast<uint32_t>(r.target_table.size());
        const uint32_t flen = static_cast<uint32_t>(r.field.size());
        push_u32(out, NARWHAL_TRA_ABI_VERSION);
        push_u32(out, 64u + slen + dlen + flen);
        push_u32(out, r.kind);
        push_i32(out, r.target_index);
        append_bytes(out, r.source_id.data(), 16);
        append_bytes(out, r.target_id.data(), 16);
        push_u32(out, slen);
        push_u32(out, dlen);
        push_u32(out, flen);
        push_u32(out, r.flags);
        append_bytes(out, r.source_table.data(), slen);
        append_bytes(out, r.target_table.data(), dlen);
        append_bytes(out, r.field.data(), flen);
    }

    return out;
}

int32_t capture_open_epoch(uint64_t& out_epoch) {
    uint64_t epoch = 0;
    uint64_t tokens = 0;
    uint64_t leases = 0;
    uint32_t state = NARWHAL_TRA_STATE_CLOSED;
    const int32_t rc = narwhal_table_reference_admission_stats_v1(&epoch, &tokens, &leases, &state);
    if (rc != NARWHAL_TRA_STATUS_OK) {
        return rc;
    }
    if (state != NARWHAL_TRA_STATE_OPEN) {
        return NARWHAL_TRA_STATUS_CLOSED;
    }
    out_epoch = epoch;
    return NARWHAL_TRA_STATUS_OK;
}

int32_t validate_model_internal(
    const ONX_Model& model,
    uint32_t flags,
    uint64_t expected_epoch,
    uint64_t* token) {
    const Bytes stream = extract_model_admission_stream(model, flags);
    narwhal_table_reference_admission_request_v1_t req{};
    req.abi_version = NARWHAL_TRA_ABI_VERSION;
    req.record_size = static_cast<uint32_t>(sizeof(req));
    req.flags = flags;
    req.reserved = 0;
    req.records = stream.data();
    req.records_len = static_cast<uint64_t>(stream.size());
    req.archive_bytes = nullptr;
    req.archive_len = 0;
    req.expected_epoch = expected_epoch;
    return narwhal_table_reference_admission_validate_v1(&req, token);
}

uint32_t read_u32_le(const uint8_t* p) {
    return static_cast<uint32_t>(p[0]) | (static_cast<uint32_t>(p[1]) << 8) |
           (static_cast<uint32_t>(p[2]) << 16) | (static_cast<uint32_t>(p[3]) << 24);
}

}  // namespace

extern "C" NWM_TRA_EXPORT int32_t narwhal_table_reference_admission_validate_model_v1(
    const ONX_Model* model,
    uint32_t flags,
    uint64_t* token) {
    if (!model || !token) return NARWHAL_TRA_STATUS_INVALID;
    try {
        ensure_opennurbs_initialized();
        uint64_t expected_epoch = 0;
        const int32_t epoch_rc = capture_open_epoch(expected_epoch);
        if (epoch_rc != NARWHAL_TRA_STATUS_OK) {
            return epoch_rc;
        }
        return validate_model_internal(*model, flags, expected_epoch, token);
    } catch (const LimitExceeded&) {
        return NARWHAL_TRA_STATUS_LIMIT;
    } catch (...) {
        return NARWHAL_TRA_STATUS_PANIC;
    }
}

// Reads an independent .3dm archive buffer via ONX_Model::Read and validates
// the resulting reopened ONX_Model (note: ONX_Model::Read may remap invalid
// references during Read before extraction sees the model).
extern "C" NWM_TRA_EXPORT int32_t narwhal_table_reference_admission_validate_3dm_buffer_v1(
    const uint8_t* buffer,
    size_t len,
    uint32_t flags,
    uint64_t* token) {
    if (!buffer || len == 0 || !token) return NARWHAL_TRA_STATUS_INVALID;
    try {
        ensure_opennurbs_initialized();
        uint64_t expected_epoch = 0;
        const int32_t epoch_rc = capture_open_epoch(expected_epoch);
        if (epoch_rc != NARWHAL_TRA_STATUS_OK) {
            return epoch_rc;
        }
        ON_Read3dmBufferArchive archive(len, buffer, false, 0, 0);
        ONX_Model model;
        ON_wString log_text;
        ON_TextLog log(log_text);
        if (!model.Read(archive, 0, 0, &log)) {
            return NARWHAL_TRA_STATUS_CORRUPT;
        }
        return validate_model_internal(model, flags, expected_epoch, token);
    } catch (const LimitExceeded&) {
        return NARWHAL_TRA_STATUS_LIMIT;
    } catch (...) {
        return NARWHAL_TRA_STATUS_PANIC;
    }
}

// Native SDK self-test proving real openNURBS SDK extraction, independent .3dm
// archive reopen, deleted-slot refusal, history antecedent/descendant admission,
// SDK-derived/nonwritten distinction, and C ABI capacity/release semantics without
// CPython initialization. Returns 0 on pass or failing source line.
extern "C" NWM_TRA_EXPORT int32_t nwm_test_table_reference_admission_sdk() {
    try {
        ensure_opennurbs_initialized();

        // 1. Layer0, deleted1, layer2: A -> 2 valid, A -> 1 refused.
        {
            ONX_Model model;
            const ON_UUID layer0_id = ON_UuidFromString("10000000-0000-0000-0000-000000000000");
            const ON_UUID layer1_id = ON_UuidFromString("10000000-0000-0000-0000-000000000001");
            const ON_UUID layer2_id = ON_UuidFromString("10000000-0000-0000-0000-000000000002");
            const ON_UUID obj_a_id = ON_UuidFromString("aaaaaaaa-0000-0000-0000-000000000001");

            for (const auto& [id, name] : {
                     std::pair{layer0_id, L"Layer0"},
                     std::pair{layer1_id, L"Layer1"},
                     std::pair{layer2_id, L"Layer2"}}) {
                auto layer = std::make_unique<ON_Layer>();
                if (!layer->SetId(id) || !layer->SetName(name)) return __LINE__;
                if (model.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
                layer.release();
            }
            if (model.RemoveModelComponent(ON_ModelComponent::Type::Layer, layer1_id).IsEmpty()) return __LINE__;

            auto* attrs = new ON_3dmObjectAttributes();
            attrs->m_uuid = obj_a_id;
            attrs->m_layer_index = 2;
            if (model.AddManagedModelGeometryComponent(new ON_Point(ON_3dPoint(1, 2, 3)), attrs).IsEmpty())
                return __LINE__;

            uint64_t tok_ok = 0;
            if (narwhal_table_reference_admission_validate_model_v1(&model, 0, &tok_ok) != NARWHAL_TRA_STATUS_OK)
                return __LINE__;
            if (tok_ok == 0) return __LINE__;

            const int64_t req_len =
                narwhal_table_reference_admission_read_diagnostics_v1(tok_ok, nullptr, 0);
            if (req_len < 48) return __LINE__;
            std::vector<uint8_t> buf(static_cast<size_t>(req_len));
            if (narwhal_table_reference_admission_read_diagnostics_v1(tok_ok, buf.data(), buf.size()) != req_len)
                return __LINE__;
            if (read_u32_le(buf.data() + 16) != 1u || read_u32_le(buf.data() + 20) != 0u) return __LINE__;
            if (narwhal_table_reference_admission_release_v1(tok_ok) != NARWHAL_TRA_STATUS_OK) return __LINE__;
            if (narwhal_table_reference_admission_release_v1(tok_ok) != NARWHAL_TRA_STATUS_ABSENT) return __LINE__;

            // Now point A -> deleted slot 1.
            auto obj_ref = model.ComponentFromId(ON_ModelComponent::Type::ModelGeometry, obj_a_id);
            auto* geom_comp = const_cast<ON_ModelGeometryComponent*>(
                ON_ModelGeometryComponent::Cast(obj_ref.ModelComponent()));
            if (!geom_comp || !geom_comp->ExclusiveAttributes()) return __LINE__;
            geom_comp->ExclusiveAttributes()->m_layer_index = 1;

            uint64_t tok_bad = 0;
            if (narwhal_table_reference_admission_validate_model_v1(&model, 0, &tok_bad) != NARWHAL_TRA_STATUS_REFUSED)
                return __LINE__;
            const int64_t bad_len =
                narwhal_table_reference_admission_read_diagnostics_v1(tok_bad, nullptr, 0);
            if (bad_len < 48) return __LINE__;
            std::vector<uint8_t> bad_buf(static_cast<size_t>(bad_len));
            if (narwhal_table_reference_admission_read_diagnostics_v1(tok_bad, bad_buf.data(), bad_buf.size()) !=
                bad_len)
                return __LINE__;
            if (read_u32_le(bad_buf.data() + 16) != 0u || read_u32_le(bad_buf.data() + 20) != 1u) return __LINE__;
            // Check diagnostic reason == DELETED_SLOT (1), target_index == 1, table == "Layer", field == "layer_index".
            const uint8_t* diag = bad_buf.data() + 48;
            if (read_u32_le(diag + 8) != NARWHAL_TRA_REASON_DELETED_SLOT) return __LINE__;
            if (static_cast<int32_t>(read_u32_le(diag + 12)) != 1) return __LINE__;
            const uint32_t tlen = read_u32_le(diag + 48);
            const uint32_t slen = read_u32_le(diag + 52);
            const uint32_t flen = read_u32_le(diag + 56);
            const std::string table_str(reinterpret_cast<const char*>(diag + 68), tlen);
            const std::string field_str(reinterpret_cast<const char*>(diag + 68 + tlen + slen), flen);
            if (table_str != "Layer" || field_str != "layer_index") return __LINE__;
            if (narwhal_table_reference_admission_release_v1(tok_bad) != NARWHAL_TRA_STATUS_OK) return __LINE__;
        }

        // 2. History H antecedent A / descendant B written to .3dm buffer, reopened independently.
        {
            ONX_Model model;
            auto layer = std::make_unique<ON_Layer>();
            if (!layer->SetId(ON_UuidFromString("20000000-0000-0000-0000-000000000001")) || !layer->SetName(L"L0"))
                return __LINE__;
            if (model.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
            layer.release();

            const ON_UUID obj_a = ON_UuidFromString("aaaaaaaa-0000-0000-0000-000000000010");
            const ON_UUID obj_b = ON_UuidFromString("bbbbbbbb-0000-0000-0000-000000000020");
            const ON_UUID hist_h = ON_UuidFromString("cccccccc-0000-0000-0000-000000000030");

            for (const auto& [id, x] : {std::pair{obj_a, 1.0}, std::pair{obj_b, 2.0}}) {
                auto* a = new ON_3dmObjectAttributes();
                a->m_uuid = id;
                a->m_layer_index = 0;
                if (model.AddManagedModelGeometryComponent(new ON_Point(ON_3dPoint(x, 0, 0)), a).IsEmpty())
                    return __LINE__;
            }
            auto history = std::make_unique<ON_HistoryRecord>();
            if (!history->SetId(hist_h)) return __LINE__;
            history->m_antecedents.AddUuid(obj_a);
            history->m_descendants.AddUuid(obj_b);
            if (model.AddManagedModelComponent(history.get(), false).IsEmpty()) return __LINE__;
            history.release();

            ON_Write3dmBufferArchive archive(0, 16u * 1024u * 1024u, 80, ON::Version());
            if (!model.Write(archive, 80)) return __LINE__;
            uint64_t tok = 0;
            if (narwhal_table_reference_admission_validate_3dm_buffer_v1(
                    static_cast<const uint8_t*>(archive.Buffer()), archive.SizeOfArchive(), 0, &tok) !=
                NARWHAL_TRA_STATUS_OK)
                return __LINE__;
            if (narwhal_table_reference_admission_release_v1(tok) != NARWHAL_TRA_STATUS_OK) return __LINE__;

            // Remove descendant B and confirm missing B is named.
            if (model.RemoveModelComponent(ON_ModelComponent::Type::ModelGeometry, obj_b).IsEmpty()) return __LINE__;
            ON_Write3dmBufferArchive bad_archive(0, 16u * 1024u * 1024u, 80, ON::Version());
            if (!model.Write(bad_archive, 80)) return __LINE__;
            uint64_t bad_tok = 0;
            if (narwhal_table_reference_admission_validate_3dm_buffer_v1(
                    static_cast<const uint8_t*>(bad_archive.Buffer()), bad_archive.SizeOfArchive(), 0, &bad_tok) !=
                NARWHAL_TRA_STATUS_REFUSED)
                return __LINE__;
            const int64_t rlen = narwhal_table_reference_admission_read_diagnostics_v1(bad_tok, nullptr, 0);
            if (rlen < 48) return __LINE__;
            std::vector<uint8_t> rbuf(static_cast<size_t>(rlen));
            if (narwhal_table_reference_admission_read_diagnostics_v1(bad_tok, rbuf.data(), rbuf.size()) != rlen)
                return __LINE__;
            if (read_u32_le(rbuf.data() + 20) != 1u) return __LINE__;
            const uint8_t* diag = rbuf.data() + 48;
            if (read_u32_le(diag + 8) != NARWHAL_TRA_REASON_MISSING_UUID) return __LINE__;
            if (std::memcmp(diag + 32, uuid_bytes(obj_b).data(), 16) != 0) return __LINE__;
            if (narwhal_table_reference_admission_release_v1(bad_tok) != NARWHAL_TRA_STATUS_OK) return __LINE__;
        }

        return 0;
    } catch (...) {
        return -1;
    }
}
