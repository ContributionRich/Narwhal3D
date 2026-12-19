// SPDX-License-Identifier: GPL-3.0-or-later
//
// A1 IO: Exact selected-object 3DM dependency-closure SDK glue (#665, OURS policy).
//
// Pure C++17 + openNURBS 8.35 + Rust C ABI (`narwhal_selected_archive_*_v1`):
// requires no CPython initialization. All UUID/reference/representation admission,
// transitive dependency-closure planning, index remapping, handle lifecycle
// (close-and-drain BUSY), and atomic destination write live in Rust (`selected_archive.rs`).
// OpenNURBS model inspection, archive serialization, annotation override transfer,
// and independent reopen verification live here.

#if __has_include("opennurbs.h")
#include "opennurbs.h"
#include "opennurbs_extensions.h"
#elif __has_include("lib/opennurbs/opennurbs.h")
#include "lib/opennurbs/opennurbs.h"
#include "lib/opennurbs/opennurbs_extensions.h"
#else
#include "../lib/opennurbs/opennurbs.h"
#include "../lib/opennurbs/opennurbs_extensions.h"
#endif

#include "include/narwhal_selected_archive.h"

#include <algorithm>
#include <cctype>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <limits>
#include <map>
#include <memory>
#include <new>
#include <set>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#if !defined(_WIN32)
#include <unistd.h>
#endif

extern "C" void nwm_sha256(const uint8_t* data, size_t len, uint8_t* out);

// Defined in static openNURBS (`opennurbs_render_content.cpp`) and bound identically in `mirror.cpp`.
void SetModel(const ON_RenderContent& rc, ONX_Model& model);

namespace {

using Bytes = std::vector<uint8_t>;
constexpr int kArchive3dmVersion = 80;
constexpr size_t kMaxArchiveStream = 512u * 1024u * 1024u;

#if defined(__GNUC__) || defined(__clang__)
#define NWSA_EXPORT __attribute__((visibility("default")))
#else
#define NWSA_EXPORT
#endif

// ---------------------------------------------------------------- UUID & LE Helpers

struct UuidKey {
    uint8_t bytes[16];
    bool operator<(const UuidKey& other) const {
        return std::memcmp(bytes, other.bytes, 16) < 0;
    }
    bool operator==(const UuidKey& other) const {
        return std::memcmp(bytes, other.bytes, 16) == 0;
    }
    bool is_nil() const {
        for (uint8_t b : bytes) {
            if (b != 0) return false;
        }
        return true;
    }
};

uint8_t hex_nibble(char c) {
    if (c >= '0' && c <= '9') return static_cast<uint8_t>(c - '0');
    if (c >= 'a' && c <= 'f') return static_cast<uint8_t>(10 + (c - 'a'));
    if (c >= 'A' && c <= 'F') return static_cast<uint8_t>(10 + (c - 'A'));
    throw std::runtime_error("invalid UUID hex character");
}

UuidKey to_uuid_key(const ON_UUID& id) {
    UuidKey key{};
    if (ON_UuidIsNil(id)) return key;
    char text[37] = {};
    ON_UuidToString(id, text);
    size_t out_idx = 0;
    for (size_t i = 0; i < 36 && text[i] != '\0'; ++i) {
        if (text[i] == '-') continue;
        if (i + 1 >= 36 || out_idx >= 16) throw std::runtime_error("malformed UUID string");
        key.bytes[out_idx++] =
            static_cast<uint8_t>((hex_nibble(text[i]) << 4) | hex_nibble(text[i + 1]));
        ++i;
    }
    if (out_idx != 16) throw std::runtime_error("incomplete UUID conversion");
    return key;
}

ON_UUID from_uuid_key(const uint8_t* raw) {
    bool all_zero = true;
    for (int i = 0; i < 16; ++i) {
        if (raw[i] != 0) {
            all_zero = false;
            break;
        }
    }
    if (all_zero) return ON_nil_uuid;
    static constexpr char kHex[] = "0123456789abcdef";
    char text[37] = {};
    size_t pos = 0;
    for (size_t i = 0; i < 16; ++i) {
        if (i == 4 || i == 6 || i == 8 || i == 10) text[pos++] = '-';
        text[pos++] = kHex[raw[i] >> 4];
        text[pos++] = kHex[raw[i] & 0x0F];
    }
    text[36] = '\0';
    return ON_UuidFromString(text);
}

std::string utf8_string(const ON_wString& text) {
    const ON_String s(text);
    return s.Array() ? std::string(s.Array(), static_cast<size_t>(s.Length())) : std::string();
}

uint32_t read_u32_le(const uint8_t* p) {
    return static_cast<uint32_t>(p[0]) | (static_cast<uint32_t>(p[1]) << 8) |
           (static_cast<uint32_t>(p[2]) << 16) | (static_cast<uint32_t>(p[3]) << 24);
}

int32_t read_i32_le(const uint8_t* p) {
    return static_cast<int32_t>(read_u32_le(p));
}

uint64_t read_u64_le(const uint8_t* p) {
    uint64_t v = 0;
    for (int i = 0; i < 8; ++i) {
        v |= static_cast<uint64_t>(p[i]) << (8 * i);
    }
    return v;
}

// ---------------------------------------------------------------- Authority Input Struct

struct AuthorityOverride {
    UuidKey object_uuid{};
    uint32_t representation = NARWHAL_SELECTED_ARCHIVE_REPR_SDK_GEOMETRY;
    uint32_t authority_kind = NARWHAL_SELECTED_ARCHIVE_AUTHORITY_NONE;
    uint64_t master_generation = 0;
    UuidKey paired_object_uuid{};
    uint8_t authority_sha256[32] = {};
    bool has_sha256 = false;
    std::string master_key;
    Bytes authority_bytes;
};

// ---------------------------------------------------------------- OpenNURBS Copy Helpers

template <class T>
std::unique_ptr<T> read_standalone_object(const Bytes& bytes) {
    if (bytes.empty()) throw std::runtime_error("empty archive buffer");
    ON_Read3dmBufferArchive archive(bytes.size(), bytes.data(), false, kArchive3dmVersion, ON::Version());
    archive.SetReferencedComponentIndexMapping(false);
    ON_Object* raw = nullptr;
    const int rc = archive.ReadObject(&raw);
    std::unique_ptr<ON_Object> owned(raw);
    if (rc != 1 || !owned) throw std::runtime_error("openNURBS buffer ReadObject failed");
    T* typed = T::Cast(owned.get());
    if (!typed) throw std::runtime_error("openNURBS buffer produced unexpected object class");
    owned.release();
    return std::unique_ptr<T>(typed);
}

Bytes write_standalone_object(const ON_Object& obj) {
    std::unique_ptr<ON_Object> copy(obj.Duplicate());
    if (!copy) throw std::runtime_error("openNURBS Duplicate failed");
    ON_Write3dmBufferArchive archive(0, kMaxArchiveStream, kArchive3dmVersion, ON::Version());
    if (!archive.WriteObject(*copy)) throw std::runtime_error("openNURBS WriteObject failed");
    const auto* data = static_cast<const uint8_t*>(archive.Buffer());
    if (!data || archive.SizeOfArchive() == 0) throw std::runtime_error("empty openNURBS archive");
    return Bytes(data, data + archive.SizeOfArchive());
}

struct SourceRow {
    const ON_ModelGeometryComponent* component = nullptr;
    const ON_Geometry* geometry = nullptr;
    const ON_3dmObjectAttributes* attributes = nullptr;
};

struct SourceIndex {
    std::map<UuidKey, SourceRow> objects_by_uuid;
    std::map<UuidKey, const ON_Layer*> layers_by_uuid;
    std::map<std::pair<uint32_t, UuidKey>, const ON_ModelComponent*> comps_by_key;
};

const ON_DimStyle* find_dimstyle_in_index(const SourceIndex& idx, const ON_UUID& id) {
    if (ON_UuidIsNil(id)) return nullptr;
    const auto key = std::make_pair(NARWHAL_SELECTED_ARCHIVE_TABLE_DIM_STYLE, to_uuid_key(id));
    auto it = idx.comps_by_key.find(key);
    if (it == idx.comps_by_key.end()) return nullptr;
    return ON_DimStyle::Cast(it->second);
}

std::unique_ptr<ON_Geometry> clone_annotation_with_overrides(const ON_Annotation& source,
                                                               const SourceIndex& src_idx) {
    const ON_UUID parent_id = source.DimensionStyleId();
    const ON_DimStyle* parent = find_dimstyle_in_index(src_idx, parent_id);
    if (!parent) {
        const auto& sys = ON_DimStyle::SystemDimstyleFromId(parent_id);
        if (ON_UuidIsNil(parent_id) || sys.Id() != parent_id) {
            throw std::runtime_error("annotation override parent dimstyle is missing");
        }
        parent = &sys;
    }
    auto style = read_standalone_object<ON_DimStyle>(write_standalone_object(*parent));
    if (!style->SetIndex(0)) throw std::runtime_error("failed to index private parent dimstyle");

    ONX_Model private_model;
    auto style_ref = private_model.AddModelComponentForExperts(style.get(), true, false, false);
    if (style_ref.IsEmpty()) throw std::runtime_error("failed to retain private parent dimstyle");
    style.release();

    std::unique_ptr<ON_Object> copy(source.Duplicate());
    if (!copy) throw std::runtime_error("annotation Duplicate failed");

    ON_Write3dmBufferArchive out_archive(0, kMaxArchiveStream, kArchive3dmVersion, ON::Version());
    auto require = [](bool ok) {
        if (!ok) throw std::runtime_error("annotation context archive write failed");
    };
    require(out_archive.Write3dmStartSection(kArchive3dmVersion, "Narwhal3D selected annotation"));
    require(out_archive.Write3dmProperties(private_model.m_properties));
    require(out_archive.Write3dmSettings(private_model.m_settings));
    require(out_archive.BeginWrite3dmBitmapTable());
    require(out_archive.EndWrite3dmBitmapTable());
    require(out_archive.BeginWrite3dmTextureMappingTable());
    require(out_archive.EndWrite3dmTextureMappingTable());
    require(out_archive.BeginWrite3dmMaterialTable());
    require(out_archive.EndWrite3dmMaterialTable());
    require(out_archive.BeginWrite3dmLinetypeTable());
    require(out_archive.EndWrite3dmLinetypeTable());
    require(out_archive.BeginWrite3dmLayerTable());
    ON_Layer private_layer(ON_Layer::Default);
    require(private_layer.SetId(ON_UuidFromString("4d7e7f4a-a82d-4cad-9d48-0a6828e47210")));
    require(private_layer.SetIndex(0));
    require(out_archive.Write3dmLayer(private_layer));
    require(out_archive.EndWrite3dmLayerTable());
    require(out_archive.BeginWrite3dmGroupTable());
    require(out_archive.EndWrite3dmGroupTable());
    require(out_archive.BeginWrite3dmDimStyleTable());
    require(out_archive.Write3dmDimStyleComponent(style_ref));
    require(out_archive.EndWrite3dmDimStyleTable());
    require(out_archive.BeginWrite3dmLightTable());
    require(out_archive.EndWrite3dmLightTable());
    require(out_archive.BeginWrite3dmHatchPatternTable());
    require(out_archive.EndWrite3dmHatchPatternTable());
    require(out_archive.BeginWrite3dmInstanceDefinitionTable());
    require(out_archive.EndWrite3dmInstanceDefinitionTable());
    require(out_archive.BeginWrite3dmObjectTable());
    require(out_archive.Write3dmObject(*copy, nullptr));
    require(out_archive.EndWrite3dmObjectTable());
    require(out_archive.BeginWrite3dmHistoryRecordTable());
    require(out_archive.EndWrite3dmHistoryRecordTable());
    require(out_archive.Write3dmEndMark());

    ON_Read3dmBufferArchive in_archive(out_archive.SizeOfArchive(), out_archive.Buffer(), false, 0, 0);
    ONX_Model read_model;
    ON_wString read_msgs;
    ON_TextLog read_log(read_msgs);
    if (!read_model.Read(in_archive, 0, 0, &read_log)) {
        throw std::runtime_error("annotation context model read failed: " + utf8_string(read_msgs));
    }
    ONX_ModelComponentIterator it(read_model, ON_ModelComponent::Type::ModelGeometry);
    auto ref = it.FirstComponentReference();
    const auto* mgc = ON_ModelGeometryComponent::Cast(ref.ModelComponent());
    const ON_Geometry* g = mgc ? mgc->Geometry(nullptr) : nullptr;
    if (!g) throw std::runtime_error("annotation context model lost geometry");
    std::unique_ptr<ON_Geometry> cloned(ON_Geometry::Cast(g->Duplicate()));
    if (!cloned) throw std::runtime_error("annotation post-read duplicate failed");
    return cloned;
}

std::unique_ptr<ON_Geometry> clone_sdk_geometry(const ON_Geometry& source,
                                                const SourceIndex& src_idx) {
    if (const auto* ann = ON_Annotation::Cast(&source)) {
        if (ann->HasDimensionStyleOverrides()) {
            return clone_annotation_with_overrides(*ann, src_idx);
        }
    }
    auto cloned = read_standalone_object<ON_Geometry>(write_standalone_object(source));
    if (const auto* src_ann = ON_Annotation::Cast(&source)) {
        auto* dst_ann = ON_Annotation::Cast(cloned.get());
        if (!dst_ann) throw std::runtime_error("annotation class changed");
        dst_ann->SetDimensionStyleIdForExperts(src_ann->DimensionStyleId(), true);
    }
    return cloned;
}

void validate_exact_solid_geometry(const ON_Geometry* g) {
    if (!g) throw std::runtime_error("authoritative archive contained no geometry");
    const auto* brep = ON_Brep::Cast(g);
    if (!brep) {
        throw std::runtime_error("authoritative exact 3DM solid payload must be an ON_Brep");
    }
    if (!brep->IsValid() || !brep->IsSolid()) {
        throw std::runtime_error("authoritative exact ON_Brep failed IsValid()/IsSolid()");
    }
}

std::unique_ptr<ON_Geometry> decode_authoritative_exact_geometry(const Bytes& payload,
                                                                   const UuidKey& expected_uuid) {
    if (payload.empty()) throw std::runtime_error("empty authoritative exact payload");
    static constexpr const char kSig[] = "3D Geometry File Format ";
    if (payload.size() >= sizeof(kSig) - 1 &&
        std::memcmp(payload.data(), kSig, sizeof(kSig) - 1) == 0) {
        ON_Read3dmBufferArchive archive(payload.size(), payload.data(), false, 0, 0);
        ONX_Model model;
        ON_wString msgs;
        ON_TextLog log(msgs);
        if (!model.Read(archive, 0, 0, &log)) {
            throw std::runtime_error("authoritative 3DM archive read failed: " + utf8_string(msgs));
        }
        const ON_Geometry* matched = nullptr;
        size_t geom_count = 0;
        const ON_Geometry* single = nullptr;
        UuidKey single_uuid{};
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::ModelGeometry);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* mgc = ON_ModelGeometryComponent::Cast(ref.ModelComponent());
            if (!mgc) continue;
            ++geom_count;
            const ON_Geometry* g = mgc->Geometry(nullptr);
            const ON_3dmObjectAttributes* a = mgc->Attributes(nullptr);
            const UuidKey obj_key = a ? to_uuid_key(a->m_uuid) : UuidKey{};
            if (geom_count == 1) {
                single = g;
                single_uuid = obj_key;
            }
            if (!expected_uuid.is_nil() && obj_key == expected_uuid) {
                if (matched) {
                    throw std::runtime_error(
                        "authoritative 3DM archive contains duplicate geometry for paired UUID");
                }
                matched = g;
            }
        }
        const ON_Geometry* selected = matched;
        if (!selected) {
            if (geom_count != 1 || (!single_uuid.is_nil() && !(single_uuid == expected_uuid))) {
                throw std::runtime_error(
                    "authoritative 3DM archive geometry does not match paired object UUID");
            }
            selected = single;
        }
        validate_exact_solid_geometry(selected);
        std::unique_ptr<ON_Geometry> out(ON_Geometry::Cast(selected->Duplicate()));
        if (!out) throw std::runtime_error("authoritative geometry Duplicate failed");
        return out;
    }

    auto geom = read_standalone_object<ON_Geometry>(payload);
    validate_exact_solid_geometry(geom.get());
    return geom;
}

// ---------------------------------------------------------------- Source Extraction

struct TableMapping {
    uint32_t abi_kind;
    ON_ModelComponent::Type on_type;
};

constexpr TableMapping kTableMappings[] = {
    {NARWHAL_SELECTED_ARCHIVE_TABLE_RENDER_MATERIAL, ON_ModelComponent::Type::RenderMaterial},
    {NARWHAL_SELECTED_ARCHIVE_TABLE_GROUP, ON_ModelComponent::Type::Group},
    {NARWHAL_SELECTED_ARCHIVE_TABLE_LINE_PATTERN, ON_ModelComponent::Type::LinePattern},
    {NARWHAL_SELECTED_ARCHIVE_TABLE_DIM_STYLE, ON_ModelComponent::Type::DimStyle},
    {NARWHAL_SELECTED_ARCHIVE_TABLE_INSTANCE_DEFINITION,
     ON_ModelComponent::Type::InstanceDefinition},
    {NARWHAL_SELECTED_ARCHIVE_TABLE_TEXT_STYLE, ON_ModelComponent::Type::TextStyle},
    {NARWHAL_SELECTED_ARCHIVE_TABLE_HATCH_PATTERN, ON_ModelComponent::Type::HatchPattern},
    {NARWHAL_SELECTED_ARCHIVE_TABLE_IMAGE, ON_ModelComponent::Type::Image},
    {NARWHAL_SELECTED_ARCHIVE_TABLE_TEXTURE_MAPPING, ON_ModelComponent::Type::TextureMapping},
    {NARWHAL_SELECTED_ARCHIVE_TABLE_SECTION_STYLE, ON_ModelComponent::Type::SectionStyle},
    {NARWHAL_SELECTED_ARCHIVE_TABLE_RENDER_CONTENT, ON_ModelComponent::Type::RenderContent},
    {NARWHAL_SELECTED_ARCHIVE_TABLE_EMBEDDED_FILE, ON_ModelComponent::Type::EmbeddedFile},
};

ON_ModelComponent::Type on_type_for_abi(uint32_t table_kind) {
    for (const auto& entry : kTableMappings) {
        if (entry.abi_kind == table_kind) return entry.on_type;
    }
    throw std::runtime_error("unknown ABI component table kind");
}

struct ExtractedInputs {
    std::vector<uint8_t> selected_uuids;
    std::vector<narwhal_selected_archive_object_input_v1_t> objects;
    std::vector<narwhal_selected_archive_layer_input_v1_t> layers;
    std::vector<narwhal_selected_archive_component_input_v1_t> components;
    std::vector<narwhal_selected_archive_object_group_v1_t> object_groups;
    std::vector<narwhal_selected_archive_idef_member_v1_t> idef_members;
    // Backing string/byte storage kept alive across `prepare_v1`.
    std::vector<std::string> strings;
    std::vector<Bytes> blobs;
};

UuidKey component_uuid_at_index(const ONX_Model& model, ON_ModelComponent::Type type, int index) {
    if (index < 0) return UuidKey{};
    const auto ref = model.ComponentFromIndex(type, index);
    if (ref.IsEmpty() || !ref.ModelComponent()) return UuidKey{};
    return to_uuid_key(ref.ModelComponent()->Id());
}

void build_source_index(const ONX_Model& model, SourceIndex& idx) {
    for (const auto type :
         {ON_ModelComponent::Type::ModelGeometry, ON_ModelComponent::Type::RenderLight}) {
        ONX_ModelComponentIterator it(model, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* mgc = ON_ModelGeometryComponent::Cast(ref.ModelComponent());
            if (!mgc) continue;
            const auto* g = mgc->Geometry(nullptr);
            const auto* a = mgc->Attributes(nullptr);
            if (!g || !a) throw std::runtime_error("incomplete ON_ModelGeometryComponent");
            idx.objects_by_uuid[to_uuid_key(a->m_uuid)] = SourceRow{mgc, g, a};
        }
    }
    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::Layer);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* layer = ON_Layer::Cast(ref.ModelComponent());
            if (!layer) continue;
            idx.layers_by_uuid[to_uuid_key(layer->Id())] = layer;
        }
    }
    for (const auto& mapping : kTableMappings) {
        ONX_ModelComponentIterator it(model, mapping.on_type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* comp = ref.ModelComponent();
            if (!comp) continue;
            idx.comps_by_key[{mapping.abi_kind, to_uuid_key(comp->Id())}] = comp;
        }
    }
}

bool is_unresolved_master_recipe(const std::string& json) {
    // Parse JSON object keys & `"kind"` value cleanly so arbitrary string labels containing
    // "native_master_ref" do not trigger a false-positive refusal.
    auto skip_ws = [&](size_t& p) {
        while (p < json.size() && std::isspace(static_cast<unsigned char>(json[p]))) ++p;
    };
    auto read_str = [&](size_t& p, std::string& out) -> bool {
        if (p >= json.size() || json[p] != '"') return false;
        ++p;
        out.clear();
        while (p < json.size()) {
            char c = json[p++];
            if (c == '\\') {
                if (p < json.size()) out.push_back(json[p++]);
                continue;
            }
            if (c == '"') return true;
            out.push_back(c);
        }
        return false;
    };
    int depth = 0;
    size_t i = 0;
    while (i < json.size()) {
        skip_ws(i);
        if (i >= json.size()) break;
        const char ch = json[i];
        if (ch == '{') {
            ++depth;
            ++i;
            continue;
        }
        if (ch == '}') {
            if (depth > 0) --depth;
            ++i;
            continue;
        }
        if (ch == '"') {
            std::string tok;
            if (!read_str(i, tok)) return true;
            size_t look = i;
            skip_ws(look);
            if (look < json.size() && json[look] == ':') {
                if (tok == "native_master_ref") return true;
                if (depth == 1 && tok == "kind") {
                    ++look;
                    skip_ws(look);
                    std::string val;
                    if (read_str(look, val) && val == "native_master_ref") {
                        return true;
                    }
                }
            }
            continue;
        }
        ++i;
    }
    return false;
}

void extract_inputs(const ONX_Model& model, const SourceIndex& src_idx,
                    const std::vector<ON_UUID>& selection,
                    const std::map<UuidKey, AuthorityOverride>& overrides,
                    ExtractedInputs& out) {
    for (const auto& id : selection) {
        const auto key = to_uuid_key(id);
        out.selected_uuids.insert(out.selected_uuids.end(), key.bytes, key.bytes + 16);
    }

    // Reserve string/blob backing storage stably using indices after collecting, or store pointers
    // in a two-pass index-to-pointer patch so `push_back` never invalidates pointers.
    struct ObjStrings {
        std::string master_key;
        std::string recipe_json;
        Bytes authority;
    };
    std::vector<ObjStrings> obj_storage;
    std::vector<std::string> layer_names;
    std::vector<std::string> comp_names;

    // 1. Layers
    for (const auto& [lkey, layer] : src_idx.layers_by_uuid) {
        narwhal_selected_archive_layer_input_v1_t rec{};
        rec.abi_version = NARWHAL_SELECTED_ARCHIVE_ABI_VERSION;
        rec.record_size = sizeof(rec);
        std::memcpy(rec.uuid, lkey.bytes, 16);
        const auto parent = to_uuid_key(layer->ParentLayerId());
        std::memcpy(rec.parent_layer_uuid, parent.bytes, 16);
        const auto mat = component_uuid_at_index(model, ON_ModelComponent::Type::RenderMaterial,
                                                 layer->RenderMaterialIndex());
        std::memcpy(rec.material_uuid, mat.bytes, 16);
        const auto lt =
            component_uuid_at_index(model, ON_ModelComponent::Type::LinePattern, layer->LinetypeIndex());
        std::memcpy(rec.linetype_uuid, lt.bytes, 16);
        rec.source_index = layer->Index();
        rec.source_linetype_index = layer->LinetypeIndex();
        std::string name = utf8_string(layer->NameAsPointer() ? layer->NameAsPointer() : L"");
        rec.name_len = name.size();
        layer_names.push_back(std::move(name));
        out.layers.push_back(rec);
    }
    for (size_t i = 0; i < out.layers.size(); ++i) {
        out.layers[i].name_utf8 =
            layer_names[i].empty() ? nullptr : reinterpret_cast<const uint8_t*>(layer_names[i].data());
    }

    // 2. Components (pre-collect EmbeddedFiles so RenderContent can link referenced embedded textures)
    std::vector<std::pair<UuidKey, std::string>> embedded_files_utf8;
    for (const auto& [ckey, comp] : src_idx.comps_by_key) {
        if (ckey.first == NARWHAL_SELECTED_ARCHIVE_TABLE_EMBEDDED_FILE) {
            if (const auto* ef = ON_EmbeddedFile::Cast(comp)) {
                std::string fname = utf8_string(ef->Filename());
                if (!fname.empty()) embedded_files_utf8.emplace_back(ckey.second, std::move(fname));
            }
        }
    }
    for (const auto& [ckey, comp] : src_idx.comps_by_key) {
        narwhal_selected_archive_component_input_v1_t rec{};
        rec.abi_version = NARWHAL_SELECTED_ARCHIVE_ABI_VERSION;
        rec.record_size = sizeof(rec);
        rec.table_kind = ckey.first;
        rec.source_index = comp->Index();
        std::memcpy(rec.uuid, ckey.second.bytes, 16);
        if (ckey.first == NARWHAL_SELECTED_ARCHIVE_TABLE_DIM_STYLE) {
            if (const auto* ds = ON_DimStyle::Cast(comp)) {
                if (ds->ParentIdIsNotNil()) {
                    const auto pid = to_uuid_key(ds->ParentId());
                    std::memcpy(rec.parent_uuid, pid.bytes, 16);
                }
            }
        } else if (ckey.first == NARWHAL_SELECTED_ARCHIVE_TABLE_RENDER_MATERIAL) {
            if (const auto* mat = ON_Material::Cast(comp)) {
                if (!ON_UuidIsNil(mat->RdkMaterialInstanceId())) {
                    const auto rdk_id = to_uuid_key(mat->RdkMaterialInstanceId());
                    std::memcpy(rec.parent_uuid, rdk_id.bytes, 16);
                }
            }
        } else if (ckey.first == NARWHAL_SELECTED_ARCHIVE_TABLE_RENDER_CONTENT) {
            if (const auto* rc = ON_RenderContent::Cast(comp)) {
                const std::string xml = utf8_string(rc->XML(true));
                for (const auto& [ef_uuid, ef_name] : embedded_files_utf8) {
                    if (xml.find(ef_name) != std::string::npos) {
                        std::memcpy(rec.extra_uuid, ef_uuid.bytes, 16);
                        break;
                    }
                }
            }
        }
        std::string name = utf8_string(comp->NameAsPointer() ? comp->NameAsPointer() : L"");
        rec.name_len = name.size();
        comp_names.push_back(std::move(name));
        out.components.push_back(rec);

        if (ckey.first == NARWHAL_SELECTED_ARCHIVE_TABLE_INSTANCE_DEFINITION) {
            if (const auto* idef = ON_InstanceDefinition::Cast(comp)) {
                const ON_SimpleArray<ON_UUID>& members = idef->InstanceGeometryIdList();
                for (int i = 0; i < members.Count(); ++i) {
                    const auto mkey = to_uuid_key(members[i]);
                    narwhal_selected_archive_idef_member_v1_t edge{};
                    edge.abi_version = NARWHAL_SELECTED_ARCHIVE_ABI_VERSION;
                    edge.record_size = sizeof(edge);
                    std::memcpy(edge.instance_def_uuid, ckey.second.bytes, 16);
                    std::memcpy(edge.member_object_uuid, mkey.bytes, 16);
                    out.idef_members.push_back(edge);
                }
            }
        }
    }
    for (size_t i = 0; i < out.components.size(); ++i) {
        out.components[i].name_utf8 =
            comp_names[i].empty() ? nullptr : reinterpret_cast<const uint8_t*>(comp_names[i].data());
    }

    // 3. Objects + groups
    for (const auto& [okey, row] : src_idx.objects_by_uuid) {
        const auto& a = *row.attributes;
        const auto& g = *row.geometry;
        narwhal_selected_archive_object_input_v1_t rec{};
        rec.abi_version = NARWHAL_SELECTED_ARCHIVE_ABI_VERSION;
        rec.record_size = sizeof(rec);
        std::memcpy(rec.uuid, okey.bytes, 16);

        const auto layer_u =
            component_uuid_at_index(model, ON_ModelComponent::Type::Layer, a.m_layer_index);
        std::memcpy(rec.layer_uuid, layer_u.bytes, 16);
        const auto mat_u = component_uuid_at_index(model, ON_ModelComponent::Type::RenderMaterial,
                                                   a.m_material_index);
        std::memcpy(rec.material_uuid, mat_u.bytes, 16);
        const auto lt_u =
            component_uuid_at_index(model, ON_ModelComponent::Type::LinePattern, a.m_linetype_index);
        std::memcpy(rec.linetype_uuid, lt_u.bytes, 16);

        if (const auto* ann = ON_Annotation::Cast(&g)) {
            const auto ds_u = to_uuid_key(ann->DimensionStyleId());
            std::memcpy(rec.dimstyle_uuid, ds_u.bytes, 16);
            if (ann->HasDimensionStyleOverrides()) {
                rec.flags |= NARWHAL_SELECTED_ARCHIVE_OBJ_HAS_DIMSTYLE_OVERRIDE;
            }
            if (!find_dimstyle_in_index(src_idx, ann->DimensionStyleId())) {
                const auto& sys = ON_DimStyle::SystemDimstyleFromId(ann->DimensionStyleId());
                if (!ON_UuidIsNil(ann->DimensionStyleId()) &&
                    sys.Id() == ann->DimensionStyleId()) {
                    rec.flags |= NARWHAL_SELECTED_ARCHIVE_OBJ_IS_SYSTEM_DIMSTYLE;
                }
            }
        }
        if (const auto* iref = ON_InstanceRef::Cast(&g)) {
            const auto id_u = to_uuid_key(iref->m_instance_definition_uuid);
            std::memcpy(rec.instance_def_uuid, id_u.bytes, 16);
        }
        if (const auto* hatch = ON_Hatch::Cast(&g)) {
            const auto hp_u = component_uuid_at_index(model, ON_ModelComponent::Type::HatchPattern,
                                                      hatch->PatternIndex());
            std::memcpy(rec.hatch_pattern_uuid, hp_u.bytes, 16);
        }
        if (a.IsInstanceDefinitionObject()) {
            rec.flags |= NARWHAL_SELECTED_ARCHIVE_OBJ_IS_IDEF_MEMBER;
        }
        rec.source_layer_index = a.m_layer_index;
        rec.source_material_index = a.m_material_index;
        rec.source_linetype_index = a.m_linetype_index;

        ON_wString repr_w, form_w, key_w, recipe_w;
        const bool has_repr = g.GetUserString(L"Narwhal3D:Representation", repr_w);
        const bool has_form = g.GetUserString(L"Narwhal3D:DocumentForm", form_w);
        const bool has_key = g.GetUserString(L"Narwhal3D:KernelShape", key_w);
        const bool has_recipe = g.GetUserString(L"Narwhal3D:Recipe", recipe_w);

        const std::string repr_s = has_repr ? utf8_string(repr_w) : std::string();
        const std::string form_s = has_form ? utf8_string(form_w) : std::string();
        std::string key_s = has_key ? utf8_string(key_w) : std::string();
        std::string recipe_s = has_recipe ? utf8_string(recipe_w) : std::string();

        if (!recipe_s.empty()) {
            if (is_unresolved_master_recipe(recipe_s)) {
                rec.flags |= NARWHAL_SELECTED_ARCHIVE_OBJ_HAS_UNRESOLVED_RECIPE_REF;
            } else {
                rec.flags |= NARWHAL_SELECTED_ARCHIVE_OBJ_HAS_VALID_RECIPE;
            }
        }

        const bool is_proxy_tagged =
            (repr_s == "analytic-master") || (form_s == "triangulated") || !key_s.empty();

        ObjStrings storage;
        storage.recipe_json = std::move(recipe_s);

        auto ov_it = overrides.find(okey);
        if (ov_it != overrides.end()) {
            const AuthorityOverride& ov = ov_it->second;
            rec.representation = ov.representation;
            rec.authority_kind = ov.authority_kind;
            rec.master_generation = ov.master_generation;
            std::memcpy(rec.paired_object_uuid, ov.paired_object_uuid.bytes, 16);
            if (ov.has_sha256) {
                rec.flags |= NARWHAL_SELECTED_ARCHIVE_OBJ_HAS_AUTHORITY_SHA256;
                std::memcpy(rec.authority_sha256, ov.authority_sha256, 32);
            }
            storage.master_key = !ov.master_key.empty() ? ov.master_key : key_s;
            storage.authority = ov.authority_bytes;
        } else if (is_proxy_tagged) {
            rec.representation = NARWHAL_SELECTED_ARCHIVE_REPR_MASTER_PROXY;
            rec.authority_kind = NARWHAL_SELECTED_ARCHIVE_AUTHORITY_NONE;
            storage.master_key = std::move(key_s);
        } else {
            rec.representation = NARWHAL_SELECTED_ARCHIVE_REPR_SDK_GEOMETRY;
            rec.authority_kind = NARWHAL_SELECTED_ARCHIVE_AUTHORITY_NONE;
        }

        if (rec.representation == NARWHAL_SELECTED_ARCHIVE_REPR_SDK_GEOMETRY && is_proxy_tagged) {
            rec.flags |= NARWHAL_SELECTED_ARCHIVE_OBJ_HAS_PROXY_MARKER;
        }

        rec.master_key_len = storage.master_key.size();
        rec.recipe_json_len = storage.recipe_json.size();
        rec.authority_bytes_len = storage.authority.size();
        obj_storage.push_back(std::move(storage));
        out.objects.push_back(rec);

        const int grp_count = a.GroupCount();
        const int* grp_list = a.GroupList();
        for (int gi = 0; gi < grp_count && grp_list; ++gi) {
            const auto gu =
                component_uuid_at_index(model, ON_ModelComponent::Type::Group, grp_list[gi]);
            if (gu.is_nil()) continue;
            narwhal_selected_archive_object_group_v1_t edge{};
            edge.abi_version = NARWHAL_SELECTED_ARCHIVE_ABI_VERSION;
            edge.record_size = sizeof(edge);
            std::memcpy(edge.object_uuid, okey.bytes, 16);
            std::memcpy(edge.group_uuid, gu.bytes, 16);
            out.object_groups.push_back(edge);
        }
    }

    out.strings.reserve(obj_storage.size() * 2 + layer_names.size() + comp_names.size());
    out.blobs.reserve(obj_storage.size());
    for (auto& s : obj_storage) {
        out.strings.push_back(std::move(s.master_key));
        out.strings.push_back(std::move(s.recipe_json));
        out.blobs.push_back(std::move(s.authority));
    }
    for (auto& s : layer_names) out.strings.push_back(std::move(s));
    for (auto& s : comp_names) out.strings.push_back(std::move(s));
    size_t str_cursor = 0;
    for (size_t i = 0; i < out.objects.size(); ++i) {
        const auto& mk = out.strings[str_cursor++];
        const auto& rc = out.strings[str_cursor++];
        const auto& au = out.blobs[i];
        out.objects[i].master_key =
            mk.empty() ? nullptr : reinterpret_cast<const uint8_t*>(mk.data());
        out.objects[i].recipe_json =
            rc.empty() ? nullptr : reinterpret_cast<const uint8_t*>(rc.data());
        out.objects[i].authority_bytes = au.empty() ? nullptr : au.data();
    }
    for (size_t i = 0; i < out.layers.size(); ++i) {
        const auto& nm = out.strings[str_cursor++];
        out.layers[i].name_utf8 =
            nm.empty() ? nullptr : reinterpret_cast<const uint8_t*>(nm.data());
    }
    for (size_t i = 0; i < out.components.size(); ++i) {
        const auto& nm = out.strings[str_cursor++];
        out.components[i].name_utf8 =
            nm.empty() ? nullptr : reinterpret_cast<const uint8_t*>(nm.data());
    }
}

// ---------------------------------------------------------------- Plan Reader & SDK Emitter

struct EmitterCtx {
    const ONX_Model* source_model = nullptr;
    const SourceIndex* source_index = nullptr;
    std::string archive_full_path;
    std::string error_message;
};

struct PlannedLayerRec {
    UuidKey uuid;
    int32_t remapped_index;
    int32_t remapped_material_index;
    int32_t remapped_linetype_index;
};

struct PlannedCompRec {
    uint32_t table_kind;
    UuidKey uuid;
    int32_t remapped_index;
};

struct PlannedObjRec {
    uint32_t flags;
    UuidKey uuid;
    uint32_t representation;
    uint32_t authority_kind;
    int32_t remapped_layer_index;
    int32_t remapped_material_index;
    int32_t remapped_linetype_index;
    std::vector<int32_t> remapped_groups;
    std::string master_key;
    std::string recipe_json;
    Bytes authority_bytes;
};

void parse_plan_bytes(const uint8_t* plan_bytes, size_t plan_len,
                      std::vector<PlannedLayerRec>& out_layers,
                      std::vector<PlannedCompRec>& out_comps,
                      std::vector<PlannedObjRec>& out_objs) {
    if (!plan_bytes || plan_len < 64) throw std::runtime_error("truncated selected-archive plan");
    if (read_u32_le(plan_bytes) != NARWHAL_SELECTED_ARCHIVE_ABI_VERSION ||
        read_u32_le(plan_bytes + 4) != 64) {
        throw std::runtime_error("invalid plan header");
    }
    const int32_t status = read_i32_le(plan_bytes + 16);
    if (status != NARWHAL_SELECTED_ARCHIVE_OK) {
        throw std::runtime_error("plan status is not OK");
    }
    const uint64_t n_obj = read_u64_le(plan_bytes + 32);
    const uint64_t n_layer = read_u64_le(plan_bytes + 40);
    const uint64_t n_comp = read_u64_le(plan_bytes + 48);
    const uint64_t n_ref = read_u64_le(plan_bytes + 56);
    if (n_ref != 0) throw std::runtime_error("unexpected refusal records in OK plan");

    size_t at = 64;
    for (uint64_t i = 0; i < n_layer; ++i) {
        if (at + 48 > plan_len) throw std::runtime_error("truncated layer record");
        if (read_u32_le(plan_bytes + at + 8) != NARWHAL_SELECTED_ARCHIVE_REC_LAYER) {
            throw std::runtime_error("unexpected record kind for layer");
        }
        PlannedLayerRec l{};
        std::memcpy(l.uuid.bytes, plan_bytes + at + 16, 16);
        l.remapped_index = read_i32_le(plan_bytes + at + 32);
        l.remapped_material_index = read_i32_le(plan_bytes + at + 40);
        l.remapped_linetype_index = read_i32_le(plan_bytes + at + 44);
        out_layers.push_back(l);
        at += 48;
    }
    for (uint64_t i = 0; i < n_comp; ++i) {
        if (at + 48 > plan_len) throw std::runtime_error("truncated component record");
        if (read_u32_le(plan_bytes + at + 8) != NARWHAL_SELECTED_ARCHIVE_REC_COMPONENT) {
            throw std::runtime_error("unexpected record kind for component");
        }
        PlannedCompRec c{};
        c.table_kind = read_u32_le(plan_bytes + at + 12);
        std::memcpy(c.uuid.bytes, plan_bytes + at + 16, 16);
        c.remapped_index = read_i32_le(plan_bytes + at + 36);
        out_comps.push_back(c);
        at += 48;
    }
    for (uint64_t i = 0; i < n_obj; ++i) {
        if (at + 88 > plan_len) throw std::runtime_error("truncated object record");
        const uint32_t rec_size = read_u32_le(plan_bytes + at + 4);
        if (read_u32_le(plan_bytes + at + 8) != NARWHAL_SELECTED_ARCHIVE_REC_OBJECT ||
            rec_size < 88 || at + rec_size > plan_len) {
            throw std::runtime_error("corrupt object record in plan");
        }
        PlannedObjRec o{};
        o.flags = read_u32_le(plan_bytes + at + 12);
        std::memcpy(o.uuid.bytes, plan_bytes + at + 16, 16);
        o.representation = read_u32_le(plan_bytes + at + 32);
        o.authority_kind = read_u32_le(plan_bytes + at + 36);
        o.remapped_layer_index = read_i32_le(plan_bytes + at + 40);
        o.remapped_material_index = read_i32_le(plan_bytes + at + 44);
        o.remapped_linetype_index = read_i32_le(plan_bytes + at + 48);
        const uint32_t grp_count = read_u32_le(plan_bytes + at + 52);
        const uint64_t mk_len = read_u64_le(plan_bytes + at + 64);
        const uint64_t rc_len = read_u64_le(plan_bytes + at + 72);
        const uint64_t au_len = read_u64_le(plan_bytes + at + 80);
        size_t cursor = at + 88;
        if (cursor + static_cast<size_t>(grp_count) * 4 + mk_len + rc_len + au_len !=
            at + rec_size) {
            throw std::runtime_error("object record length mismatch");
        }
        for (uint32_t g = 0; g < grp_count; ++g) {
            o.remapped_groups.push_back(read_i32_le(plan_bytes + cursor));
            cursor += 4;
        }
        if (mk_len > 0) {
            o.master_key.assign(reinterpret_cast<const char*>(plan_bytes + cursor), mk_len);
            cursor += mk_len;
        }
        if (rc_len > 0) {
            o.recipe_json.assign(reinterpret_cast<const char*>(plan_bytes + cursor), rc_len);
            cursor += rc_len;
        }
        if (au_len > 0) {
            o.authority_bytes.assign(plan_bytes + cursor, plan_bytes + cursor + au_len);
        }
        out_objs.push_back(std::move(o));
        at += rec_size;
    }
}

extern "C" int32_t sdk_emitter_callback(void* emitter_ctx, const uint8_t* plan_bytes,
                                        size_t plan_len,
                                        narwhal_selected_archive_sink_fn sink,
                                        void* sink_ctx) {
    if (!emitter_ctx || !sink) return NARWHAL_SELECTED_ARCHIVE_INVALID;
    auto* ctx = static_cast<EmitterCtx*>(emitter_ctx);
    try {
        std::vector<PlannedLayerRec> layers;
        std::vector<PlannedCompRec> comps;
        std::vector<PlannedObjRec> objs;
        parse_plan_bytes(plan_bytes, plan_len, layers, comps, objs);

        const ONX_Model& src = *ctx->source_model;
        const SourceIndex& idx = *ctx->source_index;
        auto target = std::make_unique<ONX_Model>();
        target->m_settings = src.m_settings;
        target->m_properties = src.m_properties;
        target->m_properties.m_PreviewImage = ON_WindowsBitmap();

        // Build remapped hatch-pattern lookup by UUID so ON_Hatch can remap PatternIndex.
        std::map<UuidKey, int32_t> remapped_hatch_idx;
        for (const auto& c : comps) {
            auto found = idx.comps_by_key.find({c.table_kind, c.uuid});
            if (found == idx.comps_by_key.end()) {
                throw std::runtime_error("planned component missing from source model");
            }
            const ON_ModelComponent* src_comp = found->second;
            std::unique_ptr<ON_ModelComponent> cloned;
            if (c.table_kind == NARWHAL_SELECTED_ARCHIVE_TABLE_IMAGE) {
                cloned = read_standalone_object<ON_Bitmap>(write_standalone_object(*src_comp));
            } else if (c.table_kind == NARWHAL_SELECTED_ARCHIVE_TABLE_EMBEDDED_FILE) {
                const auto* ef = ON_EmbeddedFile::Cast(src_comp);
                if (!ef || ef->Error()) {
                    throw std::runtime_error("invalid embedded file component");
                }
                ON_Write3dmBufferArchive ew(0, kMaxArchiveStream, kArchive3dmVersion, ON::Version());
                if (!ef->Write(ew)) throw std::runtime_error("embedded file Write failed");
                ON_Read3dmBufferArchive er(ew.SizeOfArchive(), ew.Buffer(), false,
                                            kArchive3dmVersion, ON::Version());
                auto copy = std::make_unique<ON_EmbeddedFile>();
                if (!copy->Read(er) || copy->Error()) {
                    throw std::runtime_error("embedded file Read failed");
                }
                if (!copy->SetId(ef->Id())) throw std::runtime_error("embedded file SetId failed");
                if (ef->NameIsSet() && !copy->SetName(ef->NameAsPointer())) {
                    throw std::runtime_error("embedded file SetName failed");
                }
                cloned = std::move(copy);
            } else if (c.table_kind == NARWHAL_SELECTED_ARCHIVE_TABLE_RENDER_CONTENT) {
                const auto* rc = ON_RenderContent::Cast(src_comp);
                if (!rc) throw std::runtime_error("invalid render content component");
                std::unique_ptr<ON_RenderContent> copy;
                if (ON_RenderMaterial::Cast(rc)) {
                    copy = std::make_unique<ON_RenderMaterial>();
                } else if (ON_RenderEnvironment::Cast(rc)) {
                    copy = std::make_unique<ON_RenderEnvironment>();
                } else if (ON_RenderTexture::Cast(rc)) {
                    copy = std::make_unique<ON_RenderTexture>();
                } else {
                    throw std::runtime_error("unsupported render content kind");
                }
                if (!copy->SetXML(rc->XML(true))) {
                    throw std::runtime_error("render content SetXML failed");
                }
                auto copy_identity_recursive = [](auto&& self, const ON_RenderContent& from_rc,
                                                  ON_RenderContent& to_rc) -> void {
                    if (!to_rc.SetId(from_rc.Id())) {
                        throw std::runtime_error("render content SetId failed");
                    }
                    if (from_rc.NameIsSet() ? !to_rc.SetName(from_rc.NameAsPointer())
                                            : !to_rc.ClearName()) {
                        throw std::runtime_error("render content SetName failed");
                    }
                    auto it_from = from_rc.GetChildIterator();
                    auto it_to = to_rc.GetChildIterator();
                    const ON_RenderContent* ch_from = it_from.GetNextChild();
                    ON_RenderContent* ch_to = it_to.GetNextChild();
                    for (; ch_from && ch_to;
                         ch_from = it_from.GetNextChild(), ch_to = it_to.GetNextChild()) {
                        self(self, *ch_from, *ch_to);
                    }
                    if (ch_from || ch_to) {
                        throw std::runtime_error("render content children changed");
                    }
                };
                copy_identity_recursive(copy_identity_recursive, *rc, *copy);
                cloned = std::move(copy);
            } else {
                cloned =
                    read_standalone_object<ON_ModelComponent>(write_standalone_object(*src_comp));
            }
            if (c.remapped_index >= 0 && !cloned->SetIndex(c.remapped_index)) {
                throw std::runtime_error("failed to assign remapped component index");
            }
            if (c.table_kind == NARWHAL_SELECTED_ARCHIVE_TABLE_HATCH_PATTERN) {
                remapped_hatch_idx[c.uuid] = c.remapped_index;
            }
            auto ref = target->AddModelComponentForExperts(cloned.get(), true, false, false);
            if (ref.IsEmpty()) throw std::runtime_error("target model refused component");
            cloned.release();
            if (const auto* added_rc = ON_RenderContent::Cast(ref.ModelComponent())) {
                SetModel(*added_rc, *target);
            }
        }

        for (const auto& l : layers) {
            auto found = idx.layers_by_uuid.find(l.uuid);
            if (found == idx.layers_by_uuid.end()) {
                throw std::runtime_error("planned layer missing from source model");
            }
            auto cloned = read_standalone_object<ON_Layer>(write_standalone_object(*found->second));
            if (!cloned->SetIndex(l.remapped_index)) {
                throw std::runtime_error("failed to assign remapped layer index");
            }
            cloned->SetRenderMaterialIndex(l.remapped_material_index);
            cloned->SetLinetypeIndex(l.remapped_linetype_index);
            auto ref = target->AddModelComponentForExperts(cloned.get(), true, false, false);
            if (ref.IsEmpty()) throw std::runtime_error("target model refused layer");
            cloned.release();
        }

        for (const auto& o : objs) {
            auto found = idx.objects_by_uuid.find(o.uuid);
            if (found == idx.objects_by_uuid.end()) {
                throw std::runtime_error("planned object missing from source model");
            }
            const SourceRow& row = found->second;
            std::unique_ptr<ON_Geometry> geom;
            if (o.representation == NARWHAL_SELECTED_ARCHIVE_REPR_MASTER_PROXY) {
                if (o.authority_kind != NARWHAL_SELECTED_ARCHIVE_AUTHORITY_EXACT_3DM_SOLID) {
                    return NARWHAL_SELECTED_ARCHIVE_REFUSED;
                }
                geom = decode_authoritative_exact_geometry(o.authority_bytes, o.uuid);
                geom->SetUserString(L"Narwhal3D:DocumentForm", L"exact");
                geom->SetUserString(L"Narwhal3D:Representation", L"analytic");
                if ((o.flags & NARWHAL_SELECTED_ARCHIVE_OUT_KEEP_RECIPE) != 0 &&
                    !o.recipe_json.empty()) {
                    const ON_wString recipe_w(o.recipe_json.c_str());
                    geom->SetUserString(L"Narwhal3D:Recipe", recipe_w);
                }
            } else {
                geom = clone_sdk_geometry(*row.geometry, idx);
                if (auto* hatch = ON_Hatch::Cast(geom.get())) {
                    const auto* src_hatch = ON_Hatch::Cast(row.geometry);
                    const int src_pat_idx = src_hatch ? src_hatch->PatternIndex() : hatch->PatternIndex();
                    const auto hp_uuid = component_uuid_at_index(
                        src, ON_ModelComponent::Type::HatchPattern, src_pat_idx);
                    auto hit = remapped_hatch_idx.find(hp_uuid);
                    if (hit != remapped_hatch_idx.end()) {
                        hatch->SetPatternIndex(hit->second);
                    }
                }
            }

            auto attrs = read_standalone_object<ON_3dmObjectAttributes>(
                write_standalone_object(*row.attributes));
            attrs->m_layer_index = o.remapped_layer_index;
            attrs->m_material_index = o.remapped_material_index;
            attrs->m_linetype_index = o.remapped_linetype_index;
            attrs->RemoveFromAllGroups();
            for (const int32_t gidx : o.remapped_groups) {
                attrs->AddToGroup(gidx);
            }

            std::unique_ptr<ON_ModelGeometryComponent> mgc(
                ON_ModelGeometryComponent::CreateForExperts(true, geom.get(), true, attrs.get(),
                                                            nullptr));
            if (!mgc) throw std::runtime_error("CreateForExperts failed");
            geom.release();
            attrs.release();
            auto ref = target->AddModelComponentForExperts(mgc.get(), true, false, false);
            if (ref.IsEmpty()) throw std::runtime_error("target model refused object");
            mgc.release();
        }

        ON_Write3dmBufferArchive archive(0, kMaxArchiveStream, kArchive3dmVersion, ON::Version());
        if (!ctx->archive_full_path.empty()) {
            const ON_wString full_w(ctx->archive_full_path.c_str());
            archive.SetArchiveFullPath(static_cast<const wchar_t*>(full_w));
        }
        ON_wString log_text;
        ON_TextLog log(log_text);
        if (!target->Write(archive, 8, &log)) {
            throw std::runtime_error("ONX_Model::Write failed: " + utf8_string(log_text));
        }
        const auto* buf = static_cast<const uint8_t*>(archive.Buffer());
        const size_t len = static_cast<size_t>(archive.SizeOfArchive());
        if (!buf || len == 0) throw std::runtime_error("empty emitted 3DM archive");

        // Independently reopen the emitted buffer to verify SDK readability before commit.
        {
            ON_Read3dmBufferArchive verify_in(len, buf, false, 0, 0);
            ONX_Model verified;
            ON_wString v_msgs;
            ON_TextLog v_log(v_msgs);
            if (!verified.Read(verify_in, 0, 0, &v_log)) {
                throw std::runtime_error("emitted 3DM archive failed reopen verification: " +
                                         utf8_string(v_msgs));
            }
        }

        return sink(sink_ctx, buf, len);
    } catch (const std::exception& e) {
        try {
            ctx->error_message = e.what();
        } catch (...) {
        }
        return NARWHAL_SELECTED_ARCHIVE_CORRUPT;
    } catch (...) {
        try {
            ctx->error_message = "unexpected C++ exception during selected-archive emission";
        } catch (...) {
        }
        return NARWHAL_SELECTED_ARCHIVE_PANIC;
    }
}

std::string format_refusal_message(const Bytes& diag) {
    if (diag.size() < 64) return "selected archive refused";
    const uint64_t ref_count = read_u64_le(diag.data() + 56);
    if (ref_count == 0) return "selected archive refused";
    size_t at = 64;
    if (at + 40 > diag.size()) return "selected archive refused";
    const uint64_t rlen = read_u64_le(diag.data() + at + 32);
    if (at + 40 + rlen > diag.size()) return "selected archive refused";
    return std::string(reinterpret_cast<const char*>(diag.data() + at + 40), rlen);
}

int32_t export_selected_model_impl(const ONX_Model& source,
                                   const std::vector<ON_UUID>& selection,
                                   const std::map<UuidKey, AuthorityOverride>& overrides,
                                   const std::string& dest_path,
                                   std::string& out_diagnostic) {
    SourceIndex src_idx;
    build_source_index(source, src_idx);

    ExtractedInputs inputs;
    extract_inputs(source, src_idx, selection, overrides, inputs);

    narwhal_selected_archive_prepare_request_v1_t req{};
    req.abi_version = NARWHAL_SELECTED_ARCHIVE_ABI_VERSION;
    req.record_size = sizeof(req);
    req.source_revision = static_cast<uint64_t>(source.m_properties.m_RevisionHistory.m_revision_count);
    req.selected_uuids = inputs.selected_uuids.empty() ? nullptr : inputs.selected_uuids.data();
    req.selected_count = selection.size();
    req.selected_byte_len = inputs.selected_uuids.size();
    req.objects = inputs.objects.empty() ? nullptr : inputs.objects.data();
    req.object_count = inputs.objects.size();
    req.object_byte_len =
        inputs.objects.size() * sizeof(narwhal_selected_archive_object_input_v1_t);
    req.layers = inputs.layers.empty() ? nullptr : inputs.layers.data();
    req.layer_count = inputs.layers.size();
    req.layer_byte_len = inputs.layers.size() * sizeof(narwhal_selected_archive_layer_input_v1_t);
    req.components = inputs.components.empty() ? nullptr : inputs.components.data();
    req.component_count = inputs.components.size();
    req.component_byte_len =
        inputs.components.size() * sizeof(narwhal_selected_archive_component_input_v1_t);
    req.object_groups = inputs.object_groups.empty() ? nullptr : inputs.object_groups.data();
    req.object_group_count = inputs.object_groups.size();
    req.object_group_byte_len =
        inputs.object_groups.size() * sizeof(narwhal_selected_archive_object_group_v1_t);
    req.idef_members = inputs.idef_members.empty() ? nullptr : inputs.idef_members.data();
    req.idef_member_count = inputs.idef_members.size();
    req.idef_member_byte_len =
        inputs.idef_members.size() * sizeof(narwhal_selected_archive_idef_member_v1_t);

    uint64_t token = 0;
    size_t diag_req = 0;
    Bytes diag_buf(65536);
    int32_t prep_rc = narwhal_selected_archive_prepare_v1(&req, &token, diag_buf.data(),
                                                          diag_buf.size(), &diag_req);
    if (prep_rc != NARWHAL_SELECTED_ARCHIVE_OK) {
        if (diag_req > diag_buf.size()) {
            diag_buf.resize(diag_req);
            narwhal_selected_archive_prepare_v1(&req, &token, diag_buf.data(), diag_buf.size(),
                                                &diag_req);
        }
        diag_buf.resize(diag_req);
        out_diagnostic = format_refusal_message(diag_buf);
        return prep_rc;
    }

    struct TokenGuard {
        uint64_t& token;
        ~TokenGuard() noexcept {
            if (token != 0) {
                (void)narwhal_selected_archive_release_v1(token);
                token = 0;
            }
        }
    } token_guard{token};

    EmitterCtx emit_ctx;
    emit_ctx.source_model = &source;
    emit_ctx.source_index = &src_idx;
    emit_ctx.archive_full_path = dest_path;

    narwhal_selected_archive_write_request_v1_t write_req{};
    write_req.abi_version = NARWHAL_SELECTED_ARCHIVE_ABI_VERSION;
    write_req.record_size = sizeof(write_req);
    write_req.expected_source_revision = req.source_revision;
    write_req.flags = NARWHAL_SELECTED_ARCHIVE_WRITE_CHECK_REVISION;
    write_req.destination_path = reinterpret_cast<const uint8_t*>(dest_path.data());
    write_req.destination_path_len = dest_path.size();
    write_req.emitter = sdk_emitter_callback;
    write_req.emitter_ctx = &emit_ctx;

    const int32_t write_rc = narwhal_selected_archive_write_v1(token, &write_req);
    if (write_rc != NARWHAL_SELECTED_ARCHIVE_OK) {
        out_diagnostic = emit_ctx.error_message;
    }
    const int32_t rel_rc = narwhal_selected_archive_release_v1(token);
    token = 0;
    if (write_rc != NARWHAL_SELECTED_ARCHIVE_OK) return write_rc;
    return rel_rc;
}

}  // namespace

// ---------------------------------------------------------------- Public SDK Caller & Self-Test

extern "C" NWSA_EXPORT int32_t narwhal_selected_archive_export_sdk_v1(
    const void* onx_model_ptr, const uint8_t* selected_uuids, size_t selected_count,
    const char* dest_path) {
    try {
        if (!onx_model_ptr || !dest_path || (selected_count > 0 && !selected_uuids)) {
            return NARWHAL_SELECTED_ARCHIVE_INVALID;
        }
        const auto& model = *static_cast<const ONX_Model*>(onx_model_ptr);
        std::vector<ON_UUID> selection;
        selection.reserve(selected_count);
        for (size_t i = 0; i < selected_count; ++i) {
            selection.push_back(from_uuid_key(selected_uuids + i * 16));
        }
        std::map<UuidKey, AuthorityOverride> empty_overrides;
        std::string diag;
        return export_selected_model_impl(model, selection, empty_overrides, std::string(dest_path),
                                          diag);
    } catch (...) {
        return NARWHAL_SELECTED_ARCHIVE_PANIC;
    }
}

extern "C" NWSA_EXPORT int32_t narwhal_selected_archive_test_sdk_closure_v1(const char* work_dir) {
    try {
        ON::Begin();
        if (!work_dir || work_dir[0] == '\0') return __LINE__;
        const std::string dir(work_dir);

        // Build source fixture:
        // - 3 layers (0: Default, 1: Unused, 2: TargetLayer2)
        // - 4 materials (0..2: Unused, 3: Material3)
        // - 2 groups (0: Unused, 1: Group1)
        // - Object A (exact ON_Brep box on layer2 / material3 / group1 with recipe + usertext)
        // - Object B (unrelated ON_LineCurve on layer0 / material0 / group0)
        // - Annotation Ann (ON_Text with DimensionStyle override)
        // - Block definition IDef1 with member M1 + InstanceRef R1
        ONX_Model src;
        src.m_settings.m_ModelUnitsAndTolerances.m_unit_system = ON::LengthUnitSystem::Millimeters;

        std::vector<ON_UUID> layer_ids;
        for (int i = 0; i < 3; ++i) {
            auto layer = std::make_unique<ON_Layer>();
            ON_UUID lid = ON_CreateId();
            layer->SetId(lid);
            ON_wString name;
            name.Format(L"Layer%d", i);
            layer->SetName(name);
            if (src.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
            layer.release();
            layer_ids.push_back(lid);
        }

        std::vector<ON_UUID> mat_ids;
        for (int i = 0; i < 4; ++i) {
            auto mat = std::make_unique<ON_Material>();
            ON_UUID mid = ON_CreateId();
            mat->SetId(mid);
            ON_wString name;
            name.Format(L"Material%d", i);
            mat->SetName(name);
            if (src.AddManagedModelComponent(mat.get(), false).IsEmpty()) return __LINE__;
            mat.release();
            mat_ids.push_back(mid);
        }

        std::vector<ON_UUID> grp_ids;
        for (int i = 0; i < 2; ++i) {
            auto grp = std::make_unique<ON_Group>();
            ON_UUID gid = ON_CreateId();
            grp->SetId(gid);
            ON_wString name;
            name.Format(L"Group%d", i);
            grp->SetName(name);
            if (src.AddManagedModelComponent(grp.get(), false).IsEmpty()) return __LINE__;
            grp.release();
            grp_ids.push_back(gid);
        }

        ON_DimStyle style(ON_DimStyle::Default);
        const ON_UUID ds_id = ON_CreateId();
        style.SetId(ds_id);
        style.SetName(L"SelectedStyle");
        style.SetTextHeight(2.5);
        {
            auto ds_copy = std::make_unique<ON_DimStyle>(style);
            if (src.AddManagedModelComponent(ds_copy.get(), false).IsEmpty()) return __LINE__;
            ds_copy.release();
        }

        // Exact SDK Object A
        const ON_UUID uuid_a = ON_UuidFromString("aaaaaaaa-0000-0000-0000-000000000001");
        {
            const ON_3dPoint corners[] = {ON_3dPoint(0, 0, 0), ON_3dPoint(2, 0, 0),
                                          ON_3dPoint(2, 3, 0), ON_3dPoint(0, 3, 0),
                                          ON_3dPoint(0, 0, 4), ON_3dPoint(2, 0, 4),
                                          ON_3dPoint(2, 3, 4), ON_3dPoint(0, 3, 4)};
            ON_Brep* box = ON_BrepBox(corners);
            if (!box) return __LINE__;
            box->SetUserString(L"Narwhal3D:Representation", L"analytic");
            box->SetUserString(L"Narwhal3D:Recipe", L"{\"kind\":\"box\",\"exact\":true}");
            box->SetUserString(L"PublicKey", L"ExactPayloadA");
            auto* attrs = new ON_3dmObjectAttributes();
            attrs->m_uuid = uuid_a;
            attrs->m_layer_index = 2;
            attrs->m_material_index = 3;
            attrs->SetMaterialSource(ON::material_from_object);
            attrs->AddToGroup(1);
            if (src.AddManagedModelGeometryComponent(box, attrs).IsEmpty()) return __LINE__;
        }

        // Unrelated Object B
        const ON_UUID uuid_b = ON_UuidFromString("bbbbbbbb-0000-0000-0000-000000000002");
        {
            auto* line = new ON_LineCurve(ON_3dPoint(10, 0, 0), ON_3dPoint(20, 0, 0));
            auto* attrs = new ON_3dmObjectAttributes();
            attrs->m_uuid = uuid_b;
            attrs->m_layer_index = 0;
            attrs->m_material_index = 0;
            attrs->SetMaterialSource(ON::material_from_object);
            attrs->AddToGroup(0);
            if (src.AddManagedModelGeometryComponent(line, attrs).IsEmpty()) return __LINE__;
        }

        // Annotation Ann with override
        const ON_UUID uuid_ann = ON_UuidFromString("cccccccc-0000-0000-0000-000000000003");
        {
            auto* text = new ON_Text();
            if (!text->Create(L"Override text", &style, ON_Plane::World_xy)) return __LINE__;
            text->SetTextHeight(&style, 5.25);
            auto* attrs = new ON_3dmObjectAttributes();
            attrs->m_uuid = uuid_ann;
            attrs->m_layer_index = 2;
            if (src.AddManagedModelGeometryComponent(text, attrs).IsEmpty()) return __LINE__;
        }

        const unsigned rev_before = src.m_properties.m_RevisionHistory.m_revision_count;
        const std::string out_a = dir + "/exact_a.3dm";
        std::map<UuidKey, AuthorityOverride> no_overrides;
        std::string diag;
        if (export_selected_model_impl(src, {uuid_a, uuid_ann}, no_overrides, out_a, diag) !=
            NARWHAL_SELECTED_ARCHIVE_OK) {
            return __LINE__;
        }
        if (src.m_properties.m_RevisionHistory.m_revision_count != rev_before) return __LINE__;

        // Independently reopen exact_a.3dm and assert closure + metadata + annotation override!
        {
            ONX_Model back;
            if (!back.Read(out_a.c_str())) return __LINE__;
            if (back.ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry) != 2) {
                return __LINE__;
            }
            if (back.ActiveComponentCount(ON_ModelComponent::Type::Layer) != 1) return __LINE__;
            if (back.ActiveComponentCount(ON_ModelComponent::Type::RenderMaterial) != 1) {
                return __LINE__;
            }
            if (back.ActiveComponentCount(ON_ModelComponent::Type::Group) != 1) return __LINE__;
            const auto layer_ref = back.ComponentFromIndex(ON_ModelComponent::Type::Layer, 0);
            if (layer_ref.IsEmpty() || layer_ref.ModelComponent()->Id() != layer_ids[2]) {
                return __LINE__;
            }
            const auto mat_ref = back.ComponentFromIndex(ON_ModelComponent::Type::RenderMaterial, 0);
            if (mat_ref.IsEmpty() || mat_ref.ModelComponent()->Id() != mat_ids[3]) {
                return __LINE__;
            }
            const auto grp_ref = back.ComponentFromIndex(ON_ModelComponent::Type::Group, 0);
            if (grp_ref.IsEmpty() || grp_ref.ModelComponent()->Id() != grp_ids[1]) {
                return __LINE__;
            }
            bool saw_a = false, saw_ann = false;
            ONX_ModelComponentIterator it(back, ON_ModelComponent::Type::ModelGeometry);
            for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
                 ref = it.NextComponentReference()) {
                const auto* mgc = ON_ModelGeometryComponent::Cast(ref.ModelComponent());
                const auto* g = mgc->Geometry(nullptr);
                const auto* a = mgc->Attributes(nullptr);
                if (a->m_uuid == uuid_b) return __LINE__;
                if (a->m_uuid == uuid_a) {
                    saw_a = true;
                    const auto* brep = ON_Brep::Cast(g);
                    if (!brep || !brep->IsSolid()) return __LINE__;
                    ON_wString val;
                    if (!brep->GetUserString(L"PublicKey", val) || val != L"ExactPayloadA") {
                        return __LINE__;
                    }
                    if (!brep->GetUserString(L"Narwhal3D:Recipe", val) ||
                        utf8_string(val) != "{\"kind\":\"box\",\"exact\":true}") {
                        return __LINE__;
                    }
                    if (a->m_layer_index != 0 || a->m_material_index != 0 ||
                        a->GroupCount() != 1 || a->GroupList()[0] != 0) {
                        return __LINE__;
                    }
                } else if (a->m_uuid == uuid_ann) {
                    saw_ann = true;
                    const auto* ann = ON_Annotation::Cast(g);
                    if (!ann || !ann->HasDimensionStyleOverrides() ||
                        ann->DimensionStyleId() != ds_id) {
                        return __LINE__;
                    }
                    if (ann->TextHeight(&style) != 5.25) return __LINE__;
                }
            }
            if (!saw_a || !saw_ann) return __LINE__;
        }

        // Proxy fixture P naming unavailable master with recipe/key must refuse and KEEP bytes.
        const std::string keep_path = dir + "/keep_proxy.3dm";
        {
            FILE* f = std::fopen(keep_path.c_str(), "wb");
            if (!f) return __LINE__;
            std::fwrite("KEEP", 1, 4, f);
            std::fclose(f);
        }
        const ON_UUID uuid_p = ON_UuidFromString("dddddddd-0000-0000-0000-000000000004");
        {
            auto* mesh = new ON_Mesh();
            mesh->SetVertex(0, ON_3dPoint(0, 0, 0));
            mesh->SetVertex(1, ON_3dPoint(1, 0, 0));
            mesh->SetVertex(2, ON_3dPoint(0, 1, 0));
            mesh->SetTriangle(0, 0, 1, 2);
            mesh->SetUserString(L"Narwhal3D:Representation", L"analytic-master");
            mesh->SetUserString(L"Narwhal3D:DocumentForm", L"triangulated");
            mesh->SetUserString(L"Narwhal3D:KernelShape", L"missing-master-key-P");
            mesh->SetUserString(L"Narwhal3D:Recipe", L"{\"kind\":\"native_master_ref\"}");
            auto* attrs = new ON_3dmObjectAttributes();
            attrs->m_uuid = uuid_p;
            attrs->m_layer_index = 2;
            if (src.AddManagedModelGeometryComponent(mesh, attrs).IsEmpty()) return __LINE__;
        }
        diag.clear();
        if (export_selected_model_impl(src, {uuid_p}, no_overrides, keep_path, diag) !=
            NARWHAL_SELECTED_ARCHIVE_REFUSED) {
            return __LINE__;
        }
        if (diag.find("dddddddd-0000-0000-0000-000000000004") == std::string::npos) {
            return __LINE__;
        }
        {
            char buf[16] = {};
            FILE* f = std::fopen(keep_path.c_str(), "rb");
            if (!f) return __LINE__;
            const size_t n = std::fread(buf, 1, sizeof(buf), f);
            std::fclose(f);
            if (n != 4 || std::memcmp(buf, "KEEP", 4) != 0) return __LINE__;
        }

        // Proxy fixture P2 supplying BinTools without qualified exact 3DM conversion must refuse.
        const ON_UUID uuid_p2 = ON_UuidFromString("eeeeeeee-0000-0000-0000-000000000005");
        {
            auto* mesh = new ON_Mesh();
            mesh->SetVertex(0, ON_3dPoint(0, 0, 0));
            mesh->SetVertex(1, ON_3dPoint(1, 0, 0));
            mesh->SetVertex(2, ON_3dPoint(0, 1, 0));
            mesh->SetTriangle(0, 0, 1, 2);
            mesh->SetUserString(L"Narwhal3D:Representation", L"analytic-master");
            mesh->SetUserString(L"Narwhal3D:KernelShape", L"bintools-only-key-P2");
            auto* attrs = new ON_3dmObjectAttributes();
            attrs->m_uuid = uuid_p2;
            attrs->m_layer_index = 2;
            if (src.AddManagedModelGeometryComponent(mesh, attrs).IsEmpty()) return __LINE__;
        }
        std::map<UuidKey, AuthorityOverride> bintools_overrides;
        {
            AuthorityOverride ov;
            ov.object_uuid = to_uuid_key(uuid_p2);
            ov.representation = NARWHAL_SELECTED_ARCHIVE_REPR_MASTER_PROXY;
            ov.authority_kind = NARWHAL_SELECTED_ARCHIVE_AUTHORITY_BINTOOLS_ONLY;
            ov.master_generation = 7;
            ov.paired_object_uuid = ov.object_uuid;
            ov.master_key = "bintools-only-key-P2";
            ov.authority_bytes = {'O', 'C', 'C', 'T', '_', 'B', 'I', 'N'};
            nwm_sha256(ov.authority_bytes.data(), ov.authority_bytes.size(), ov.authority_sha256);
            ov.has_sha256 = true;
            bintools_overrides[ov.object_uuid] = ov;
        }
        diag.clear();
        if (export_selected_model_impl(src, {uuid_p2}, bintools_overrides, keep_path, diag) !=
            NARWHAL_SELECTED_ARCHIVE_REFUSED) {
            return __LINE__;
        }
        if (diag.find("eeeeeeee-0000-0000-0000-000000000005") == std::string::npos) {
            return __LINE__;
        }
        {
            char buf[16] = {};
            FILE* f = std::fopen(keep_path.c_str(), "rb");
            if (!f) return __LINE__;
            const size_t n = std::fread(buf, 1, sizeof(buf), f);
            std::fclose(f);
            if (n != 4 || std::memcmp(buf, "KEEP", 4) != 0) return __LINE__;
        }

        // Proxy fixture P3 with qualified exact 3DM solid authority paired to UUID/key/generation.
        const ON_UUID uuid_p3 = ON_UuidFromString("ffffffff-0000-0000-0000-000000000006");
        {
            auto* mesh = new ON_Mesh();
            mesh->SetVertex(0, ON_3dPoint(0, 0, 0));
            mesh->SetVertex(1, ON_3dPoint(1, 0, 0));
            mesh->SetVertex(2, ON_3dPoint(0, 1, 0));
            mesh->SetTriangle(0, 0, 1, 2);
            mesh->SetUserString(L"Narwhal3D:Representation", L"analytic-master");
            mesh->SetUserString(L"Narwhal3D:DocumentForm", L"triangulated");
            mesh->SetUserString(L"Narwhal3D:KernelShape", L"exact-key-P3");
            mesh->SetUserString(L"Narwhal3D:Recipe", L"{\"kind\":\"native_master\",\"exact\":true}");
            auto* attrs = new ON_3dmObjectAttributes();
            attrs->m_uuid = uuid_p3;
            attrs->m_layer_index = 2;
            attrs->m_material_index = 3;
            attrs->SetMaterialSource(ON::material_from_object);
            if (src.AddManagedModelGeometryComponent(mesh, attrs).IsEmpty()) return __LINE__;
        }
        std::map<UuidKey, AuthorityOverride> exact_overrides;
        {
            const ON_3dPoint corners[] = {ON_3dPoint(0, 0, 0), ON_3dPoint(3, 0, 0),
                                          ON_3dPoint(3, 3, 0), ON_3dPoint(0, 3, 0),
                                          ON_3dPoint(0, 0, 3), ON_3dPoint(3, 0, 3),
                                          ON_3dPoint(3, 3, 3), ON_3dPoint(0, 3, 3)};
            std::unique_ptr<ON_Brep> exact_box(ON_BrepBox(corners));
            if (!exact_box) return __LINE__;
            AuthorityOverride ov;
            ov.object_uuid = to_uuid_key(uuid_p3);
            ov.representation = NARWHAL_SELECTED_ARCHIVE_REPR_MASTER_PROXY;
            ov.authority_kind = NARWHAL_SELECTED_ARCHIVE_AUTHORITY_EXACT_3DM_SOLID;
            ov.master_generation = 11;
            ov.paired_object_uuid = ov.object_uuid;
            ov.master_key = "exact-key-P3";
            ov.authority_bytes = write_standalone_object(*exact_box);
            nwm_sha256(ov.authority_bytes.data(), ov.authority_bytes.size(), ov.authority_sha256);
            ov.has_sha256 = true;
            exact_overrides[ov.object_uuid] = ov;
        }
        const std::string out_p3 = dir + "/exact_p3.3dm";
        if (export_selected_model_impl(src, {uuid_p3}, exact_overrides, out_p3, diag) !=
            NARWHAL_SELECTED_ARCHIVE_OK) {
            return __LINE__;
        }
        {
            ONX_Model back;
            if (!back.Read(out_p3.c_str())) return __LINE__;
            if (back.ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry) != 1) {
                return __LINE__;
            }
            ONX_ModelComponentIterator it(back, ON_ModelComponent::Type::ModelGeometry);
            const auto* mgc = ON_ModelGeometryComponent::Cast(it.FirstComponentReference().ModelComponent());
            const auto* brep = mgc ? ON_Brep::Cast(mgc->Geometry(nullptr)) : nullptr;
            if (!brep || !brep->IsSolid() || brep->m_F.Count() != 6) return __LINE__;
            ON_wString val;
            if (!brep->GetUserString(L"Narwhal3D:DocumentForm", val) || val != L"exact") {
                return __LINE__;
            }
        }

        return 0;
    } catch (...) {
        return -1;
    }
}
