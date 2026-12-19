// SPDX-License-Identifier: GPL-3.0-or-later
//
// A1 native view foundation: C++ openNURBS SDK glue (#674, OURS policy).
// Extracts owned versioned attribute batches (`NWARB01`) from an ONX_Model or
// .3dm buffer archive in exact document/file order (ModelGeometry then
// RenderLight), without CPython initialization or Python object addresses,
// and hands them to the Rust admission/paging cursor ABI (`open_v1`/`next_v1`/`close_v1`).

#include "opennurbs.h"
#include "opennurbs_extensions.h"
#include "include/narwhal_attribute_records.h"

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <limits>
#include <memory>
#include <mutex>
#include <new>
#include <stdexcept>
#include <string>
#include <vector>

namespace {

constexpr int kArchive3dmVersion = 80;
using Bytes = std::vector<uint8_t>;

struct LimitError : std::runtime_error {
    using std::runtime_error::runtime_error;
};

void ensure_sdk_initialized() {
    static std::once_flag once;
    std::call_once(once, [] { ON::Begin(); });
}

void append_bytes(Bytes& out, const void* data, size_t size) {
    if (size > NARWHAL_ATTR_MAX_BATCH_BYTES - out.size()) {
        throw LimitError("attribute batch exceeds byte limit");
    }
    if (size == 0) return;
    if (!data) throw std::runtime_error("null attribute batch source");
    const auto* begin = static_cast<const uint8_t*>(data);
    out.insert(out.end(), begin, begin + size);
}

void put_u8(Bytes& out, uint8_t v) { append_bytes(out, &v, 1); }

void put_u32(Bytes& out, uint32_t v) {
    const uint8_t b[4] = {
        static_cast<uint8_t>(v),
        static_cast<uint8_t>(v >> 8),
        static_cast<uint8_t>(v >> 16),
        static_cast<uint8_t>(v >> 24),
    };
    append_bytes(out, b, sizeof(b));
}

void put_i32(Bytes& out, int32_t v) { put_u32(out, static_cast<uint32_t>(v)); }

void put_u64(Bytes& out, uint64_t v) {
    const uint8_t b[8] = {
        static_cast<uint8_t>(v),
        static_cast<uint8_t>(v >> 8),
        static_cast<uint8_t>(v >> 16),
        static_cast<uint8_t>(v >> 24),
        static_cast<uint8_t>(v >> 32),
        static_cast<uint8_t>(v >> 40),
        static_cast<uint8_t>(v >> 48),
        static_cast<uint8_t>(v >> 56),
    };
    append_bytes(out, b, sizeof(b));
}

void put_f64(Bytes& out, double v) {
    uint64_t bits = 0;
    static_assert(sizeof(bits) == sizeof(v), "double must be 64 bits");
    std::memcpy(&bits, &v, sizeof(bits));
    put_u64(out, bits);
}

uint8_t hex_nibble(char c) {
    if (c >= '0' && c <= '9') return static_cast<uint8_t>(c - '0');
    if (c >= 'a' && c <= 'f') return static_cast<uint8_t>(10 + (c - 'a'));
    if (c >= 'A' && c <= 'F') return static_cast<uint8_t>(10 + (c - 'A'));
    throw std::runtime_error("invalid hex digit in ON_UUID");
}

void uuid_to_bytes(const ON_UUID& id, uint8_t out[16]) {
    char text[37] = {};
    ON_UuidToString(id, text);
    size_t out_idx = 0;
    for (size_t i = 0; text[i] != '\0' && out_idx < 16;) {
        if (text[i] == '-') {
            ++i;
            continue;
        }
        if (text[i + 1] == '\0') throw std::runtime_error("truncated ON_UUID string");
        out[out_idx++] = static_cast<uint8_t>((hex_nibble(text[i]) << 4) | hex_nibble(text[i + 1]));
        i += 2;
    }
    if (out_idx != 16) throw std::runtime_error("malformed ON_UUID string");
}

bool is_goo(const ON_UserData& item) {
    return item.IsUnknownUserData() || dynamic_cast<const ON_UnknownUserData*>(&item) != nullptr;
}

std::unique_ptr<ON_UnknownUserData> clone_goo(const ON_UserData& item) {
    const auto* from = dynamic_cast<const ON_UnknownUserData*>(&item);
    if (!from) throw std::runtime_error("unknown native userdata has unexpected class");
    if (from->m_sizeof_buffer < 0 || (from->m_sizeof_buffer > 0 && !from->m_buffer) ||
        static_cast<size_t>(from->m_sizeof_buffer) > NARWHAL_ATTR_MAX_ARCHIVE_BYTES) {
        throw std::runtime_error("unknown native userdata payload invalid");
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

Bytes serialize_attributes_archive(const ON_3dmObjectAttributes& attrs) {
    std::unique_ptr<ON_Object> copy(attrs.Duplicate());
    if (!copy) throw std::runtime_error("attribute duplication failed");

    std::vector<ON_UserData*> order;
    std::vector<std::unique_ptr<ON_UnknownUserData>> clones;
    for (const auto* item = attrs.FirstUserData(); item; item = item->Next()) {
        if (is_goo(*item)) {
            clones.push_back(clone_goo(*item));
            order.push_back(clones.back().get());
            continue;
        }
        auto* copied = copy->GetUserData(item->m_userdata_uuid);
        if (!copied) {
            if (item->m_userdata_copycount == 0) continue;
            throw std::runtime_error("attribute userdata cannot be copied");
        }
        copied->m_userdata_copycount = item->m_userdata_copycount;
        order.push_back(copied);
    }
    // Always restore userdata order when >= 2 items or any unknown goo item was
    // cloned: ON_Object::Duplicate/CopyUserData prepends items, reversing order.
    if (!clones.empty() || order.size() >= 2) {
        std::vector<ON_UserData*> held;
        for (auto* u = copy->FirstUserData(); u; u = u->Next()) held.push_back(u);
        for (auto* u : held) {
            if (!copy->DetachUserData(u)) throw std::runtime_error("cannot detach attribute userdata");
            if (std::find(order.begin(), order.end(), u) == order.end()) delete u;
        }
        for (auto it = order.rbegin(); it != order.rend(); ++it) {
            if (!copy->AttachUserData(*it)) throw std::runtime_error("cannot attach attribute userdata");
            for (auto& c : clones) {
                if (c.get() == *it) c.release();
            }
        }
    }

    ON_Write3dmBufferArchive archive(0, NARWHAL_ATTR_MAX_ARCHIVE_BYTES, kArchive3dmVersion, ON::Version());
    if (!archive.WriteObject(*copy)) {
        throw LimitError("attribute archive serialization failed or exceeded limit");
    }
    const auto* data = static_cast<const uint8_t*>(archive.Buffer());
    const size_t size = archive.SizeOfArchive();
    if (!data || size == 0) {
        throw std::runtime_error("attribute archive size invalid");
    }
    if (size > NARWHAL_ATTR_MAX_ARCHIVE_BYTES) {
        throw LimitError("attribute archive size exceeds limit");
    }
    return Bytes(data, data + size);
}

struct Row {
    const ON_ModelGeometryComponent* component;
    const ON_Geometry* geometry;
    const ON_3dmObjectAttributes* attributes;
};

// Exact document traversal order matching mirror.cpp::rows (ModelGeometry then
// RenderLight, preserving table/file order; never sorted by display name).
std::vector<Row> collect_rows(const ONX_Model& model) {
    const unsigned count = model.ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry) +
                           model.ActiveComponentCount(ON_ModelComponent::Type::RenderLight);
    if (count > NARWHAL_ATTR_MAX_RECORDS) {
        throw LimitError("attribute batch row limit exceeded");
    }
    std::vector<Row> out;
    out.reserve(count);
    for (const auto type : {ON_ModelComponent::Type::ModelGeometry, ON_ModelComponent::Type::RenderLight}) {
        ONX_ModelComponentIterator it(model, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* c = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!c) throw std::runtime_error("unsupported native model component");
            const auto* g = c->Geometry(nullptr);
            const auto* a = c->Attributes(nullptr);
            if (!g || !a) throw std::runtime_error("incomplete native object");
            out.push_back({c, g, a});
        }
    }
    if (out.size() != count) {
        throw std::runtime_error("model membership changed while extracting attributes");
    }
    return out;
}

Bytes extract_attribute_batch(const ONX_Model& model) {
    const auto row_list = collect_rows(model);
    Bytes out;
    append_bytes(out, "NWARB01\0", 8);
    put_u32(out, NARWHAL_ATTRIBUTE_RECORDS_ABI_VERSION);
    put_u32(out, NARWHAL_ATTRIBUTE_RECORDS_BATCH_HEADER_SIZE);
    put_u32(out, static_cast<uint32_t>(row_list.size()));
    put_u32(out, 0u);  // flags

    for (size_t i = 0; i < row_list.size(); ++i) {
        const auto& a = *row_list[i].attributes;
        if (ON_UuidIsNil(a.m_uuid)) {
            throw std::runtime_error("object attribute UUID cannot be nil");
        }
        uint8_t uuid_bytes[16] = {};
        uuid_to_bytes(a.m_uuid, uuid_bytes);

        uint8_t layer_uuid_bytes[16] = {};
        const auto layer_ref = model.ComponentFromIndex(ON_ModelComponent::Type::Layer, a.m_layer_index);
        if (!layer_ref.IsEmpty() && layer_ref.ModelComponent()) {
            uuid_to_bytes(layer_ref.ModelComponent()->Id(), layer_uuid_bytes);
        }

        const ON_String utf8_name(a.m_name);
        const size_t name_len = static_cast<size_t>(utf8_name.Length());
        if (name_len > NARWHAL_ATTR_MAX_NAME_BYTES) {
            throw LimitError("attribute name exceeds limit");
        }

        const int group_count_raw = a.GroupCount();
        if (group_count_raw < 0) {
            throw std::runtime_error("attribute group count invalid");
        }
        if (static_cast<size_t>(group_count_raw) > NARWHAL_ATTR_MAX_GROUPS) {
            throw LimitError("attribute group count exceeds limit");
        }
        const size_t group_count = static_cast<size_t>(group_count_raw);
        const int* group_list = group_count > 0 ? a.GroupList() : nullptr;
        if (group_count > 0 && !group_list) {
            throw std::runtime_error("attribute group list missing");
        }

        if (!std::isfinite(a.m_plot_weight_mm)) {
            throw std::runtime_error("attribute plot weight is non-finite");
        }

        const Bytes archive = serialize_attributes_archive(a);
        const size_t rec_size = static_cast<size_t>(NARWHAL_ATTRIBUTE_RECORDS_RECORD_PREFIX_SIZE) +
                                name_len + group_count * 4u + archive.size();
        if (rec_size > std::numeric_limits<uint32_t>::max()) {
            throw LimitError("attribute record size overflow");
        }

        put_u32(out, NARWHAL_ATTRIBUTE_RECORDS_ABI_VERSION);
        put_u32(out, static_cast<uint32_t>(rec_size));
        append_bytes(out, uuid_bytes, 16);
        put_u64(out, static_cast<uint64_t>(i));
        append_bytes(out, layer_uuid_bytes, 16);
        put_i32(out, static_cast<int32_t>(a.m_layer_index));
        put_i32(out, static_cast<int32_t>(a.m_material_index));
        put_i32(out, static_cast<int32_t>(a.m_linetype_index));
        put_i32(out, static_cast<int32_t>(a.m_display_order));

        put_u8(out, static_cast<uint8_t>(a.m_color.Red()));
        put_u8(out, static_cast<uint8_t>(a.m_color.Green()));
        put_u8(out, static_cast<uint8_t>(a.m_color.Blue()));
        put_u8(out, static_cast<uint8_t>(a.m_color.Alpha()));

        put_u8(out, static_cast<uint8_t>(a.m_plot_color.Red()));
        put_u8(out, static_cast<uint8_t>(a.m_plot_color.Green()));
        put_u8(out, static_cast<uint8_t>(a.m_plot_color.Blue()));
        put_u8(out, static_cast<uint8_t>(a.m_plot_color.Alpha()));

        put_f64(out, a.m_plot_weight_mm);

        put_u8(out, static_cast<uint8_t>(a.ColorSource()));
        put_u8(out, static_cast<uint8_t>(a.MaterialSource()));
        put_u8(out, static_cast<uint8_t>(a.LinetypeSource()));
        put_u8(out, static_cast<uint8_t>(a.PlotColorSource()));
        put_u8(out, static_cast<uint8_t>(a.PlotWeightSource()));
        put_u8(out, static_cast<uint8_t>(a.Mode()));
        put_u8(out, a.IsVisible() ? 1u : 0u);
        put_u8(out, 0u);  // reserved

        put_u32(out, static_cast<uint32_t>(name_len));
        put_u32(out, static_cast<uint32_t>(group_count));
        put_u32(out, static_cast<uint32_t>(archive.size()));
        put_u32(out, 0u);  // reserved2

        if (name_len > 0) {
            append_bytes(out, utf8_name.Array(), name_len);
        }
        for (size_t g = 0; g < group_count; ++g) {
            put_i32(out, static_cast<int32_t>(group_list[g]));
        }
        append_bytes(out, archive.data(), archive.size());
    }
    return out;
}

uint32_t le_u32(const uint8_t* p) {
    return static_cast<uint32_t>(p[0]) | (static_cast<uint32_t>(p[1]) << 8) |
           (static_cast<uint32_t>(p[2]) << 16) | (static_cast<uint32_t>(p[3]) << 24);
}

int32_t le_i32(const uint8_t* p) { return static_cast<int32_t>(le_u32(p)); }

uint64_t le_u64(const uint8_t* p) {
    uint64_t v = 0;
    for (int i = 0; i < 8; ++i) v |= static_cast<uint64_t>(p[i]) << (8 * i);
    return v;
}

double le_f64(const uint8_t* p) {
    const uint64_t bits = le_u64(p);
    double v = 0.0;
    std::memcpy(&v, &bits, sizeof(v));
    return v;
}

}  // namespace

/// Open an owned versioned attribute-batch cursor from a live C++ `ONX_Model`
/// without CPython initialization.
int32_t narwhal_attribute_records_open_model_v1(const ONX_Model* model, uint64_t* cursor_token) {
    if (!model || !cursor_token) return NARWHAL_ATTR_INVALID;
    try {
        const Bytes batch = extract_attribute_batch(*model);
        narwhal_attribute_records_open_request_v1_t req{};
        req.abi_version = NARWHAL_ATTRIBUTE_RECORDS_ABI_VERSION;
        req.record_size = sizeof(req);
        req.flags = 0;
        req.batch = batch.data();
        req.batch_len = static_cast<uint64_t>(batch.size());
        return narwhal_attribute_records_open_v1(&req, cursor_token);
    } catch (const LimitError&) {
        return NARWHAL_ATTR_LIMIT;
    } catch (const std::bad_alloc&) {
        return NARWHAL_ATTR_LIMIT;
    } catch (...) {
        return NARWHAL_ATTR_CORRUPT;
    }
}

/// Open an owned versioned attribute-batch cursor from an encoded `.3dm` byte
/// buffer using `ON_Read3dmBufferArchive` and `ONX_Model::Read`.
extern "C" int32_t narwhal_attribute_records_open_3dm_v1(
    const uint8_t* archive_bytes, size_t archive_len, uint64_t* cursor_token) {
    if (!archive_bytes || archive_len == 0 || !cursor_token) return NARWHAL_ATTR_INVALID;
    try {
        ensure_sdk_initialized();
        ON_Read3dmBufferArchive archive(archive_len, archive_bytes, false, 0, 0);
        ONX_Model model;
        ON_wString log_text;
        ON_TextLog log(log_text);
        if (!model.Read(archive, 0, 0, &log)) {
            return NARWHAL_ATTR_CORRUPT;
        }
        return narwhal_attribute_records_open_model_v1(&model, cursor_token);
    } catch (const LimitError&) {
        return NARWHAL_ATTR_LIMIT;
    } catch (const std::bad_alloc&) {
        return NARWHAL_ATTR_LIMIT;
    } catch (...) {
        return NARWHAL_ATTR_CORRUPT;
    }
}

/// Real pinned-SDK native caller acceptance test (no CPython initialization).
/// Returns 0 on success, nonzero source line on failure.
extern "C" int narwhal_attribute_records_sdk_self_test(void) {
    try {
        ensure_sdk_initialized();
        ONX_Model model;
        const ON_UUID layer2_uuid = ON_UuidFromString("22222222-0000-0000-0000-000000000002");
        for (int i = 0; i < 3; ++i) {
            auto layer = std::make_unique<ON_Layer>();
            if (i == 2) {
                layer->SetId(layer2_uuid);
            } else {
                layer->SetId();
            }
            ON_wString lname;
            lname.Format(L"Layer %d", i);
            layer->SetName(lname);
            layer->SetIndex(i);
            if (model.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
            layer.release();
        }
        for (int i = 0; i < 4; ++i) {
            auto group = std::make_unique<ON_Group>();
            group->SetId();
            ON_wString gname;
            gname.Format(L"Group %d", i);
            group->SetName(gname);
            group->SetIndex(i);
            if (model.AddManagedModelComponent(group.get(), false).IsEmpty()) return __LINE__;
            group.release();
        }
        for (int i = 0; i < 6; ++i) {
            auto material = std::make_unique<ON_Material>();
            material->SetId();
            ON_wString mname;
            mname.Format(L"Material %d", i);
            material->SetName(mname);
            material->SetIndex(i);
            if (model.AddManagedModelComponent(material.get(), false).IsEmpty()) return __LINE__;
            material.release();
        }
        for (int i = 0; i < 5; ++i) {
            auto linetype = std::make_unique<ON_Linetype>();
            linetype->SetId();
            ON_wString tname;
            tname.Format(L"Linetype %d", i);
            linetype->SetName(tname);
            linetype->SetIndex(i);
            if (model.AddManagedModelComponent(linetype.get(), false).IsEmpty()) return __LINE__;
            linetype.release();
        }

        const ON_UUID uuid_a = ON_UuidFromString("aaaaaaaa-0000-0000-0000-000000000001");
        const ON_UUID uuid_b = ON_UuidFromString("bbbbbbbb-0000-0000-0000-000000000002");

        ON_3dmObjectAttributes attr_a;
        attr_a.m_uuid = uuid_a;
        attr_a.m_name = L"z";
        attr_a.m_layer_index = 2;
        attr_a.m_color = ON_Color(1, 2, 3, 255);
        attr_a.SetColorSource(ON::color_from_object);
        attr_a.m_plot_weight_mm = 0.25;
        attr_a.SetPlotWeightSource(ON::plot_weight_from_object);
        attr_a.m_material_index = 5;
        attr_a.SetMaterialSource(ON::material_from_object);
        attr_a.m_linetype_index = 4;
        attr_a.SetLinetypeSource(ON::linetype_from_object);
        attr_a.AddToGroup(1);
        attr_a.AddToGroup(3);
        attr_a.SetUserString(L"k", L"v");

        ON_3dmObjectAttributes attr_b;
        attr_b.m_uuid = uuid_b;
        attr_b.m_name = L"";
        attr_b.m_layer_index = 0;

        ON_Point pt_a(ON_3dPoint(0.0, 0.0, 0.0));
        ON_Point pt_b(ON_3dPoint(1.0, 0.0, 0.0));
        if (model.AddModelGeometryComponent(&pt_a, &attr_a, false).IsEmpty()) return __LINE__;
        if (model.AddModelGeometryComponent(&pt_b, &attr_b, false).IsEmpty()) return __LINE__;

        ON_Write3dmBufferArchive out_3dm(0, NARWHAL_ATTR_MAX_BATCH_BYTES, 8, ON::Version());
        if (!model.Write(out_3dm, 8, nullptr)) return __LINE__;
        const auto* raw_3dm = static_cast<const uint8_t*>(out_3dm.Buffer());
        const size_t raw_3dm_len = out_3dm.SizeOfArchive();
        if (!raw_3dm || raw_3dm_len == 0) return __LINE__;

        uint64_t token = 0;
        if (narwhal_attribute_records_open_3dm_v1(raw_3dm, raw_3dm_len, &token) != NARWHAL_ATTR_OK) {
            return __LINE__;
        }
        if (token == 0) return __LINE__;

        // Mutate a separate model; old cursor must remain completely unchanged.
        ONX_Model other;
        ON_Point pt_other(ON_3dPoint(9.0, 9.0, 9.0));
        ON_3dmObjectAttributes attr_other;
        attr_other.m_uuid = ON_CreateId();
        attr_other.m_name = L"mutated-other";
        if (other.AddModelGeometryComponent(&pt_other, &attr_other, false).IsEmpty()) return __LINE__;

        // Query length with NULL/0 capacity -> CAPACITY, cursor unadvanced.
        narwhal_attribute_records_next_request_v1_t query{};
        query.abi_version = NARWHAL_ATTRIBUTE_RECORDS_ABI_VERSION;
        query.record_size = sizeof(query);
        query.cursor_token = token;
        query.max_records = 1;
        uint64_t required = 0;
        if (narwhal_attribute_records_next_v1(&query, &required) != NARWHAL_ATTR_CAPACITY) return __LINE__;
        if (required <= NARWHAL_ATTRIBUTE_RECORDS_PAGE_HEADER_SIZE) return __LINE__;

        // Page 1 (object A): file order 0, name "z", RGB(1,2,3), width 0.25, groups [1,3], layer 2.
        Bytes page_a(static_cast<size_t>(required), 0);
        narwhal_attribute_records_next_request_v1_t read_a = query;
        read_a.output = page_a.data();
        read_a.capacity = static_cast<uint64_t>(page_a.size());
        uint64_t written = 0;
        if (narwhal_attribute_records_next_v1(&read_a, &written) != NARWHAL_ATTR_OK) return __LINE__;
        if (written != required) return __LINE__;
        if (le_u32(page_a.data() + 0) != 1 || le_u32(page_a.data() + 4) != 48) return __LINE__;
        if (le_u32(page_a.data() + 32) != 1 || le_u32(page_a.data() + 36) != 1) return __LINE__;

        const uint8_t* rec_a = page_a.data() + 48;
        uint8_t expected_uuid_a[16] = {};
        uuid_to_bytes(uuid_a, expected_uuid_a);
        if (std::memcmp(rec_a + 8, expected_uuid_a, 16) != 0) return __LINE__;
        if (le_u64(rec_a + 24) != 0) return __LINE__;
        if (le_i32(rec_a + 48) != 2) return __LINE__;
        if (rec_a[64] != 1 || rec_a[65] != 2 || rec_a[66] != 3) return __LINE__;
        if (le_f64(rec_a + 72) != 0.25) return __LINE__;
        const uint32_t name_len_a = le_u32(rec_a + 88);
        const uint32_t group_cnt_a = le_u32(rec_a + 92);
        const uint32_t arch_len_a = le_u32(rec_a + 96);
        if (name_len_a != 1 || rec_a[104] != 'z') return __LINE__;
        if (group_cnt_a != 2 || le_i32(rec_a + 105) != 1 || le_i32(rec_a + 109) != 3) return __LINE__;

        // Independently reopen the produced opaque attribute archive with ON_Read3dmBufferArchive.
        const uint8_t* arch_a = rec_a + 104 + name_len_a + group_cnt_a * 4;
        ON_Read3dmBufferArchive verify_arch(arch_len_a, arch_a, false, kArchive3dmVersion, ON::Version());
        verify_arch.SetReferencedComponentIndexMapping(false);
        ON_Object* raw_obj = nullptr;
        if (verify_arch.ReadObject(&raw_obj) != 1 || !raw_obj) return __LINE__;
        std::unique_ptr<ON_Object> owned_a(raw_obj);
        const auto* decoded_a = ON_3dmObjectAttributes::Cast(owned_a.get());
        if (!decoded_a) return __LINE__;
        if (decoded_a->m_uuid != uuid_a || decoded_a->m_layer_index != 2) return __LINE__;
        if (decoded_a->m_plot_weight_mm != 0.25) return __LINE__;
        if (decoded_a->GroupCount() != 2 || decoded_a->GroupList()[0] != 1 || decoded_a->GroupList()[1] != 3) {
            return __LINE__;
        }
        ON_wString val;
        if (!decoded_a->GetUserString(L"k", val) || !ON_wString::EqualOrdinal(val, L"v", false)) return __LINE__;

        // Page 2 (object B): file order 1, blank name "".
        required = 0;
        if (narwhal_attribute_records_next_v1(&query, &required) != NARWHAL_ATTR_CAPACITY) return __LINE__;
        Bytes page_b(static_cast<size_t>(required), 0);
        narwhal_attribute_records_next_request_v1_t read_b = query;
        read_b.output = page_b.data();
        read_b.capacity = static_cast<uint64_t>(page_b.size());
        if (narwhal_attribute_records_next_v1(&read_b, &written) != NARWHAL_ATTR_OK) return __LINE__;
        const uint8_t* rec_b = page_b.data() + 48;
        uint8_t expected_uuid_b[16] = {};
        uuid_to_bytes(uuid_b, expected_uuid_b);
        if (std::memcmp(rec_b + 8, expected_uuid_b, 16) != 0) return __LINE__;
        if (le_u64(rec_b + 24) != 1 || le_u32(rec_b + 88) != 0) return __LINE__;

        // Close cursor and verify stale-next refusal + unsupported version refusal.
        if (narwhal_attribute_records_close_v1(token) != NARWHAL_ATTR_OK) return __LINE__;
        if (narwhal_attribute_records_next_v1(&query, &required) != NARWHAL_ATTR_STALE) return __LINE__;
        query.abi_version = 99;
        if (narwhal_attribute_records_next_v1(&query, &required) != NARWHAL_ATTR_UNSUPPORTED_VERSION) {
            return __LINE__;
        }
        return 0;
    } catch (...) {
        return -1;
    }
}
