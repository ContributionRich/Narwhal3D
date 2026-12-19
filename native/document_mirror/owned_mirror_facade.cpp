// SPDX-License-Identifier: GPL-3.0-or-later
// CPython-free SDK-only core for the owned document-mirror facade (#663).
//
// No Python.h, no bindings.h, no pybind11, and no callbacks into Python exist in
// this translation unit. It owns openNURBS ONX_Model file reading, private-copy
// writing (leaving source revision history, properties, and records unchanged),
// SDK-level record extraction, and registers the default SDK backend with the
// Rust handle/lease/close-and-drain registry.

#include "include/owned_mirror_facade.h"
#include "opennurbs.h"
#include "opennurbs_extensions.h"

#include <algorithm>
#include <atomic>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <exception>
#include <limits>
#include <memory>
#include <mutex>
#include <new>
#include <shared_mutex>
#include <stdexcept>
#include <string>
#include <unordered_map>
#include <utility>
#include <vector>

#if defined(_WIN32)
#define NWM_OMF_EXPORT __declspec(dllexport)
#else
#define NWM_OMF_EXPORT __attribute__((visibility("default")))
#endif

static_assert(sizeof(narwhal_owned_mirror_backend_v1_t) == 64, "BackendV1 size");
static_assert(offsetof(narwhal_owned_mirror_backend_v1_t, open_model) == 16, "BackendV1.open_model");
static_assert(sizeof(narwhal_owned_mirror_open_request_v1_t) == 40, "OpenRequestV1 size");
static_assert(offsetof(narwhal_owned_mirror_open_request_v1_t, backend) == 24, "OpenRequestV1.backend");
static_assert(sizeof(narwhal_owned_mirror_open_result_v1_t) == 40, "OpenResultV1 size");
static_assert(offsetof(narwhal_owned_mirror_open_result_v1_t, model_uuid) == 24, "OpenResultV1.model_uuid");
static_assert(sizeof(narwhal_owned_mirror_retain_request_v1_t) == 24, "RetainRequestV1 size");
static_assert(sizeof(narwhal_owned_mirror_retain_result_v1_t) == 24, "RetainResultV1 size");
static_assert(sizeof(narwhal_owned_mirror_records_request_v1_t) == 48, "RecordsRequestV1 size");
static_assert(offsetof(narwhal_owned_mirror_records_request_v1_t, required_len) == 40, "RecordsRequestV1.required_len");
static_assert(sizeof(narwhal_owned_mirror_records_header_v1_t) == 88, "RecordsHeaderV1 size");
static_assert(offsetof(narwhal_owned_mirror_records_header_v1_t, stream_sha256) == 40, "RecordsHeaderV1.stream_sha256");
static_assert(offsetof(narwhal_owned_mirror_records_header_v1_t, model_uuid) == 72, "RecordsHeaderV1.model_uuid");
static_assert(sizeof(narwhal_owned_mirror_write_copy_request_v1_t) == 56, "WriteCopyRequestV1 size");
static_assert(offsetof(narwhal_owned_mirror_write_copy_request_v1_t, archive_path) == 32, "WriteCopyRequestV1.archive_path");

extern "C" {
int32_t nwm_owned_mirror_register_backend(const narwhal_owned_mirror_backend_v1_t* backend);
int32_t nwm_owned_mirror_sdk_model_for_token(uint64_t token, uint64_t* out_sdk_model);
void nwm_sha256(const unsigned char* data, size_t len, unsigned char* out);
}

// Ours (static openNURBS): the mirror's own render settings only.
ON_XMLNode& ON_GetRdkDocNode(const ON_3dmRenderSettings& rs);

namespace {

constexpr size_t kMaxStreamBytes = 512u * 1024u * 1024u;
constexpr size_t kMaxFieldBytes = 16u * 1024u * 1024u;
constexpr int kArchive3dmVersion = 80;
constexpr unsigned char kLargeFieldTag[] = {'N', 'W', 'M', '-', 'S', 'H', 'A', '2', '5', '6', 0};

using Bytes = std::vector<unsigned char>;
using RecordsHookFn = Bytes (*)(const ONX_Model&);
using CloneHookFn = std::unique_ptr<ONX_Model> (*)(const ONX_Model&);

struct OwnedMirrorCore {
    std::shared_ptr<ONX_Model> model;
    Bytes source_bytes;
    std::shared_mutex lock;
};

struct OwnedBuffer {
    Bytes data;
};

std::once_flag g_on_begin_once;
std::mutex g_models_mutex;
std::unordered_map<uint64_t, std::shared_ptr<OwnedMirrorCore>> g_models;
uint64_t g_next_model_id = 1;

std::mutex g_buffers_mutex;
std::unordered_map<uint64_t, std::unique_ptr<OwnedBuffer>> g_buffers;
uint64_t g_next_buffer_id = 1;

std::once_flag g_hooks_once;
std::atomic<RecordsHookFn> g_records_hook{nullptr};
std::atomic<CloneHookFn> g_clone_hook{nullptr};

thread_local std::string g_last_error;

void set_last_error(const char* msg) noexcept {
    try {
        g_last_error = msg ? msg : "";
    } catch (...) {
    }
}

void ensure_opennurbs_started() {
    std::call_once(g_on_begin_once, []() { ON::Begin(); });
}

std::string log_to_string(const ON_wString& text) {
    const ON_String s(text);
    return s.Array() ? std::string(s.Array(), static_cast<size_t>(s.Length())) : std::string("(no openNURBS log)");
}

void append_bytes(Bytes& out, const void* data, size_t size) {
    if (size > kMaxStreamBytes - out.size()) throw std::runtime_error("mirror stream limit");
    if (!size) return;
    const auto* begin = static_cast<const unsigned char*>(data);
    out.insert(out.end(), begin, begin + size);
}

void write_u32(Bytes& out, uint32_t v) {
    const unsigned char d[] = {
        static_cast<unsigned char>(v),
        static_cast<unsigned char>(v >> 8),
        static_cast<unsigned char>(v >> 16),
        static_cast<unsigned char>(v >> 24),
    };
    append_bytes(out, d, 4);
}

void write_blob(Bytes& out, const void* data, size_t size) {
    if (size > std::numeric_limits<uint32_t>::max()) throw std::runtime_error("mirror field limit");
    write_u32(out, static_cast<uint32_t>(size));
    append_bytes(out, data, size);
}

void write_field(Bytes& out, unsigned char tag, const Bytes& value) {
    out.push_back(tag);
    if (value.size() <= kMaxFieldBytes) {
        write_blob(out, value.data(), value.size());
        return;
    }
    Bytes digest(kLargeFieldTag, kLargeFieldTag + sizeof(kLargeFieldTag));
    digest.resize(sizeof(kLargeFieldTag) + 32);
    nwm_sha256(value.data(), value.size(), digest.data() + sizeof(kLargeFieldTag));
    write_blob(out, digest.data(), digest.size());
}

Bytes utf8_of(const ON_wString& text) {
    const ON_String s(text);
    return s.Array() ? Bytes(s.Array(), s.Array() + s.Length()) : Bytes();
}

Bytes id_bytes(const ON_UUID& id) {
    char text[37] = {};
    ON_UuidToString(id, text);
    return Bytes(text, text + 36);
}

Bytes i32_bytes(int v) {
    Bytes out;
    write_u32(out, static_cast<uint32_t>(v));
    return out;
}

class CanonicalArchive : public ON_Write3dmBufferArchive {
public:
    CanonicalArchive()
        : ON_Write3dmBufferArchive(0, kMaxStreamBytes, kArchive3dmVersion, ON::Version()) {}
    std::vector<std::pair<size_t, size_t>> bookkeeping;

protected:
    size_t Internal_WriteOverride(size_t count, const void* data) override {
        ON_3DM_BIG_CHUNK chunk;
        const auto position = CurrentPosition();
        if (position > kMaxStreamBytes || count > kMaxStreamBytes - position) return 0;
        if (count == 8 && GetCurrentChunk(chunk) > 0 && chunk.m_bLongChunk &&
            position + count == chunk.m_start_offset) {
            const auto crc = chunk.SizeofCRC();
            if (crc && chunk.m_end_offset >= crc) {
                bookkeeping.emplace_back(static_cast<size_t>(chunk.m_end_offset - crc), static_cast<size_t>(crc));
            }
            if (chunk.m_typecode == TCODE_OPENNURBS_CLASS_USERDATA_HEADER) {
                bookkeeping.emplace_back(static_cast<size_t>(chunk.m_start_offset + 32), 4);
            }
        }
        return ON_Write3dmBufferArchive::Internal_WriteOverride(count, data);
    }
};

void canonicalize(Bytes& out, const std::vector<std::pair<size_t, size_t>>& bookkeeping) {
    for (const auto& f : bookkeeping) {
        if (f.first > out.size() || f.second > out.size() - f.first) {
            throw std::runtime_error("invalid native archive bookkeeping boundary");
        }
        std::fill(out.begin() + f.first, out.begin() + f.first + f.second, 0);
    }
}

template <class T>
Bytes archive_pod(const T& value) {
    CanonicalArchive archive;
    if (!value.Write(archive)) throw std::runtime_error("mirror document serialization failed");
    const auto* data = static_cast<const unsigned char*>(archive.Buffer());
    Bytes out(data, data + archive.SizeOfArchive());
    canonicalize(out, archive.bookkeeping);
    return out;
}

Bytes serialize_object_copy(const ON_Object& object) {
    std::unique_ptr<ON_Object> copy(object.Duplicate());
    if (!copy) throw std::runtime_error("mirror duplication failed");
    if (auto* brep = dynamic_cast<ON_Brep*>(copy.get())) {
        (void)brep->IsSolid();
        (void)brep->BoundingBox();
    }
    CanonicalArchive archive;
    if (!archive.WriteObject(*copy)) throw std::runtime_error("mirror object serialization failed");
    const auto* data = static_cast<const unsigned char*>(archive.Buffer());
    Bytes out(data, data + archive.SizeOfArchive());
    canonicalize(out, archive.bookkeeping);
    return out;
}

void append_user_strings(Bytes& out, const ON_Object& object, unsigned char scope) {
    for (const auto* item = object.FirstUserData(); item; item = item->Next()) {
        const auto* list = dynamic_cast<const ON_UserStringList*>(item);
        if (!list) continue;
        for (int i = 0; i < list->m_e.Count(); ++i) {
            out.push_back(scope);
            const auto key = utf8_of(list->m_e[i].m_key);
            const auto value = utf8_of(list->m_e[i].m_string_value);
            write_blob(out, key.data(), key.size());
            write_blob(out, value.data(), value.size());
        }
    }
}

// Standalone SDK NWMRC01 extractor used when mirror.cpp is not linked.
// When mirror.cpp is linked, g_records_hook points to mirror.cpp's single-source records().
Bytes sdk_standalone_records(const ONX_Model& model) {
    Bytes out;
    append_bytes(out, "NWMRC01\0", 8);
    write_u32(out, 0);
    uint32_t count = 0;

    // 1. Document record (kind 3, 4 fields)
    {
        ++count;
        out.push_back(3);
        out.push_back(4);
        write_field(out, 11, archive_pod(model.m_settings));
        ON_3dmProperties properties(model.m_properties);
        properties.m_3dmArchiveFullPathName = ON_wString::EmptyString;
        write_field(out, 12, archive_pod(properties));
        Bytes doc_strings;
        ON_ClassArray<ON_UserString> strings;
        model.GetDocumentUserStrings(strings);
        for (int i = 0; i < strings.Count(); ++i) {
            const auto key = utf8_of(strings[i].m_key);
            const auto val = utf8_of(strings[i].m_string_value);
            doc_strings.push_back(0);
            write_blob(doc_strings, key.data(), key.size());
            write_blob(doc_strings, val.data(), val.size());
        }
        write_field(out, 5, doc_strings);
        write_field(out, 15, utf8_of(ON_GetRdkDocNode(model.m_settings.m_RenderSettings).String()));
    }

    // 2. Layers (kind 1, 6 fields)
    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::Layer);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* layer = dynamic_cast<const ON_Layer*>(ref.ModelComponent());
            if (!layer) throw std::runtime_error("unsupported native layer component");
            ++count;
            out.push_back(1);
            out.push_back(6);
            write_field(out, 1, id_bytes(layer->Id()));
            write_field(out, 2, utf8_of(ON_wString(layer->NameIsSet() ? layer->NameAsPointer() : L"")));
            write_field(out, 3, i32_bytes(layer->Index()));
            write_field(out, 9, ON_UuidIsNil(layer->ParentLayerId()) ? Bytes() : id_bytes(layer->ParentLayerId()));
            Bytes strings;
            append_user_strings(strings, *layer, 0);
            write_field(out, 5, strings);
            write_field(out, 10, serialize_object_copy(*layer));
        }
    }

    // 3. DimStyles (kind 4, 4 fields)
    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::DimStyle);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* style = dynamic_cast<const ON_DimStyle*>(ref.ModelComponent());
            if (!style) throw std::runtime_error("unsupported native dimstyle component");
            ++count;
            out.push_back(4);
            out.push_back(4);
            char synthetic[37] = {};
            std::snprintf(synthetic, sizeof(synthetic), "00000000-0000-0000-0000-%012x",
                          static_cast<unsigned>(style->Index()));
            write_field(out, 1, Bytes(synthetic, synthetic + 36));
            write_field(out, 2, utf8_of(ON_wString(style->NameIsSet() ? style->NameAsPointer() : L"")));
            write_field(out, 3, i32_bytes(style->Index()));
            std::unique_ptr<ON_Object> copy(style->Duplicate());
            auto* comp = dynamic_cast<ON_ModelComponent*>(copy.get());
            if (!comp || !comp->ClearId()) throw std::runtime_error("cannot clear dimstyle copy id");
            CanonicalArchive archive;
            if (!archive.WriteObject(*copy)) throw std::runtime_error("dimstyle serialization failed");
            const auto* data = static_cast<const unsigned char*>(archive.Buffer());
            Bytes archived(data, data + archive.SizeOfArchive());
            canonicalize(archived, archive.bookkeeping);
            write_field(out, 10, archived);
        }
    }

    // 4. Component tables (kind 6, 5 fields) in canonical order
    {
        struct StandaloneTable {
            const char* name;
            ON_ModelComponent::Type type;
            unsigned code;
        };
        static const StandaloneTable kTables[] = {
            {"Group", ON_ModelComponent::Type::Group, 1},
            {"RenderMaterial", ON_ModelComponent::Type::RenderMaterial, 2},
            {"LinePattern", ON_ModelComponent::Type::LinePattern, 3},
            {"TextStyle", ON_ModelComponent::Type::TextStyle, 4},
            {"HatchPattern", ON_ModelComponent::Type::HatchPattern, 5},
            {"InstanceDefinition", ON_ModelComponent::Type::InstanceDefinition, 6},
            {"Image", ON_ModelComponent::Type::Image, 7},
            {"TextureMapping", ON_ModelComponent::Type::TextureMapping, 8},
            {"HistoryRecord", ON_ModelComponent::Type::HistoryRecord, 9},
            {"SectionStyle", ON_ModelComponent::Type::SectionStyle, 12},
        };
        for (const auto& table : kTables) {
            ONX_ModelComponentIterator it(model, table.type);
            for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
                const auto* component = ref.ModelComponent();
                if (!component) throw std::runtime_error("null model component");
                ++count;
                out.push_back(6);
                out.push_back(5);
                Bytes cid;
                if (!ON_UuidIsNil(component->Id())) {
                    cid = id_bytes(component->Id());
                } else {
                    char synthetic[37] = {};
                    std::snprintf(synthetic, sizeof(synthetic), "00000000-0000-%04x-0000-%012x",
                                  table.code, static_cast<unsigned>(component->Index()));
                    cid.assign(synthetic, synthetic + 36);
                }
                write_field(out, 1, cid);
                write_field(out, 14, Bytes(table.name, table.name + std::strlen(table.name)));
                write_field(out, 2, utf8_of(ON_wString(component->NameIsSet() ? component->NameAsPointer() : L"")));
                write_field(out, 3, i32_bytes(component->Index()));
                write_field(out, 10, serialize_object_copy(*component));
            }
        }
    }

    // 5. Plug-in user data (kind 5, 2 fields)
    for (int i = 0; i < model.m_userdata_table.Count(); ++i) {
        const auto* entry = model.m_userdata_table[i];
        if (!entry) throw std::runtime_error("null plug-in user table entry");
        ++count;
        out.push_back(5);
        out.push_back(2);
        write_field(out, 1, id_bytes(entry->m_uuid));
        static const ON_UUID rdk = ON_UuidFromString("16592d58-4a2f-401d-bf5e-3b87741c1b1b");
        if (entry->m_uuid == rdk) {
            write_field(out, 13, Bytes{'d', 'e', 'r', 'i', 'v', 'e', 'd'});
        } else {
            Bytes payload;
            write_u32(payload, entry->m_goo.m_typecode);
            write_u32(payload, static_cast<uint32_t>(entry->m_goo.m_value));
            write_u32(payload, entry->m_usertable_3dm_version);
            write_u32(payload, entry->m_usertable_opennurbs_version);
            if (entry->m_goo.m_value > 0 && entry->m_goo.m_goo) {
                append_bytes(payload, entry->m_goo.m_goo, static_cast<size_t>(entry->m_goo.m_value));
            }
            write_field(out, 13, payload);
        }
    }

    // 5. Model objects + render lights (kind 2, 8 fields)
    for (const auto type : {ON_ModelComponent::Type::ModelGeometry, ON_ModelComponent::Type::RenderLight}) {
        ONX_ModelComponentIterator it(model, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            const auto* c = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!c) throw std::runtime_error("unsupported native model component");
            const auto* g = c->Geometry(nullptr);
            const auto* a = c->Attributes(nullptr);
            if (!g || !a) throw std::runtime_error("incomplete native object");
            ++count;
            out.push_back(2);
            out.push_back(8);
            write_field(out, 1, id_bytes(a->m_uuid));
            write_field(out, 2, utf8_of(a->m_name));
            write_field(out, 3, i32_bytes(a->m_layer_index));
            const auto layer_ref = model.ComponentFromIndex(ON_ModelComponent::Type::Layer, a->m_layer_index);
            write_field(out, 4, layer_ref.IsEmpty() ? Bytes() : id_bytes(layer_ref.ModelComponent()->Id()));
            Bytes strings;
            append_user_strings(strings, *g, 0);
            append_user_strings(strings, *a, 1);
            write_field(out, 5, strings);
            const auto* cls = g->ClassId();
            std::string class_text = std::string(cls ? cls->ClassName() : "?") + " ";
            if (cls) {
                char u[37] = {};
                ON_UuidToString(cls->Uuid(), u);
                class_text += u;
            }
            write_field(out, 6, Bytes(class_text.begin(), class_text.end()));
            write_field(out, 7, serialize_object_copy(*g));
            write_field(out, 8, serialize_object_copy(*a));
        }
    }

    for (int i = 0; i < 4; ++i) out[8 + i] = static_cast<unsigned char>(count >> (8 * i));
    return out;
}

Bytes extract_records(const ONX_Model& model) {
    if (const auto hook = g_records_hook.load(std::memory_order_acquire)) {
        return hook(model);
    }
    return sdk_standalone_records(model);
}

Bytes read_raw_file(const std::string& path) {
    FILE* fp = ON::OpenFile(path.c_str(), "rb");
    if (!fp) throw std::runtime_error("native read failed: cannot open file");
    Bytes bytes;
    try {
        unsigned char chunk[65536];
        for (;;) {
            const size_t n = std::fread(chunk, 1, sizeof(chunk), fp);
            if (n > 0) {
                bytes.insert(bytes.end(), chunk, chunk + n);
            }
            if (n < sizeof(chunk)) {
                if (std::ferror(fp)) throw std::runtime_error("native read failed: file I/O error");
                break;
            }
        }
    } catch (...) {
        ON::CloseFile(fp);
        throw;
    }
    ON::CloseFile(fp);
    return bytes;
}

std::unique_ptr<ONX_Model> clone_for_private_write(
    const ONX_Model& source,
    const Bytes& source_bytes,
    CloneHookFn explicit_clone) {
    std::unique_ptr<ONX_Model> fresh;
    if (explicit_clone) {
        fresh = explicit_clone(source);
    } else if (const auto hook = g_clone_hook.load(std::memory_order_acquire)) {
        fresh = hook(source);
    } else if (!source_bytes.empty()) {
        fresh = std::make_unique<ONX_Model>();
        ON_Read3dmBufferArchive archive(source_bytes.size(), source_bytes.data(), false, 0, 0);
        ON_wString log_text;
        ON_TextLog log(log_text);
        if (!fresh->Read(archive, 0, 0, &log)) {
            throw std::runtime_error("native write failed: private model clone failed: " + log_to_string(log_text));
        }
    } else {
        throw std::runtime_error("native write failed: no private model clone source available");
    }
    if (fresh) {
        fresh->m_sStartSectionComments = source.m_sStartSectionComments;
    }
    return fresh;
}

void write_model_to_file(
    ONX_Model& write_model,
    const std::string& target,
    const std::string& written_for) {
    static std::atomic<uint64_t> temp_seq{0};
    const uint64_t seq = temp_seq.fetch_add(1, std::memory_order_relaxed);
    const std::string temp_path = target + ".nwm-tmp-" + std::to_string(seq);

    struct TempFileGuard {
        FILE* fp = nullptr;
        std::string path;
        bool committed = false;
        void close() noexcept {
            if (fp) {
                ON::CloseFile(fp);
                fp = nullptr;
            }
        }
        ~TempFileGuard() {
            close();
            if (!committed && !path.empty()) {
                (void)std::remove(path.c_str());
            }
        }
    };

    ON_wString log_text;
    ON_TextLog log(log_text);
    TempFileGuard guard{ON::OpenFile(temp_path.c_str(), "wb"), temp_path, false};
    if (!guard.fp) throw std::runtime_error("native write failed: the file cannot be created");
    bool ok = false;
    {
        ON_BinaryFile file(ON::archive_mode::write3dm, guard.fp);
        const ON_wString full_path(written_for.c_str());
        file.SetArchiveFullPath(static_cast<const wchar_t*>(full_path));
        ok = write_model.Write(file, 8, &log);
    }
    guard.close();
    if (!ok) {
        throw std::runtime_error("native write failed: " + log_to_string(log_text));
    }
#if defined(_WIN32)
    (void)std::remove(target.c_str());
#endif
    if (std::rename(temp_path.c_str(), target.c_str()) != 0) {
        throw std::runtime_error("native write failed: cannot commit destination file");
    }
    guard.committed = true;
}

std::shared_ptr<OwnedMirrorCore> lookup_core(uint64_t sdk_model) {
    std::lock_guard<std::mutex> guard(g_models_mutex);
    const auto it = g_models.find(sdk_model);
    return it == g_models.end() ? nullptr : it->second;
}

extern "C" int32_t sdk_open_model(
    uintptr_t,
    const uint8_t* path,
    size_t path_len,
    uint64_t* out_sdk_model,
    uint8_t* out_model_uuid_16) {
    try {
        g_last_error.clear();
        ensure_opennurbs_started();
        if (!path || !path_len || !out_sdk_model || !out_model_uuid_16) {
            set_last_error("native read failed: invalid open arguments");
            return NARWHAL_OMF_MALFORMED;
        }
        const std::string source(reinterpret_cast<const char*>(path), path_len);
        auto model = std::make_shared<ONX_Model>();
        Bytes file_bytes;
        ON_wString log_text;
        ON_TextLog log(log_text);
        if (g_clone_hook.load(std::memory_order_acquire) != nullptr) {
            if (!model->Read(source.c_str(), &log)) {
                const std::string msg = "native read failed: " + log_to_string(log_text);
                set_last_error(msg.c_str());
                return NARWHAL_OMF_FAILED;
            }
        } else {
            file_bytes = read_raw_file(source);
            ON_Read3dmBufferArchive archive(file_bytes.size(), file_bytes.data(), false, 0, 0);
            if (!model->Read(archive, 0, 0, &log)) {
                const std::string msg = "native read failed: " + log_to_string(log_text);
                set_last_error(msg.c_str());
                return NARWHAL_OMF_FAILED;
            }
        }

        ON_UUID model_id = ON_nil_uuid;
        {
            ONX_ModelComponentIterator obj_it(*model, ON_ModelComponent::Type::ModelGeometry);
            const auto first_obj = obj_it.FirstComponentReference();
            if (!first_obj.IsEmpty() && first_obj.ModelComponent()) {
                model_id = first_obj.ModelComponent()->Id();
            } else {
                ONX_ModelComponentIterator layer_it(*model, ON_ModelComponent::Type::Layer);
                const auto first_layer = layer_it.FirstComponentReference();
                if (!first_layer.IsEmpty() && first_layer.ModelComponent()) {
                    model_id = first_layer.ModelComponent()->Id();
                }
            }
        }
        std::memcpy(out_model_uuid_16, &model_id, 16);

        auto core = std::make_shared<OwnedMirrorCore>();
        core->model = std::move(model);
        core->source_bytes = std::move(file_bytes);

        std::lock_guard<std::mutex> guard(g_models_mutex);
        const uint64_t id = g_next_model_id++;
        g_models.emplace(id, std::move(core));
        *out_sdk_model = id;
        return NARWHAL_OMF_OK;
    } catch (const std::exception& exc) {
        set_last_error(exc.what());
        return NARWHAL_OMF_FAILED;
    } catch (...) {
        set_last_error("native read failed: unknown C++ exception");
        return NARWHAL_OMF_FAILED;
    }
}

extern "C" int32_t sdk_read_records(
    uintptr_t,
    uint64_t sdk_model,
    const uint8_t** out_bytes,
    size_t* out_len,
    uint64_t* out_buf_handle) {
    try {
        if (!out_bytes || !out_len || !out_buf_handle) return NARWHAL_OMF_MALFORMED;
        const auto core = lookup_core(sdk_model);
        if (!core || !core->model) {
            set_last_error("native records failed: mirror model unavailable");
            return NARWHAL_OMF_STALE;
        }
        Bytes stream;
        {
            std::shared_lock<std::shared_mutex> read_lock(core->lock);
            stream = extract_records(*core->model);
        }
        auto buf = std::make_unique<OwnedBuffer>();
        buf->data = std::move(stream);
        const uint8_t* ptr = buf->data.data();
        const size_t len = buf->data.size();
        uint64_t handle = 0;
        {
            std::lock_guard<std::mutex> guard(g_buffers_mutex);
            handle = g_next_buffer_id++;
            g_buffers.emplace(handle, std::move(buf));
        }
        *out_bytes = ptr;
        *out_len = len;
        *out_buf_handle = handle;
        return NARWHAL_OMF_OK;
    } catch (const std::exception& exc) {
        set_last_error(exc.what());
        return NARWHAL_OMF_FAILED;
    } catch (...) {
        set_last_error("native records failed: unknown C++ exception");
        return NARWHAL_OMF_FAILED;
    }
}

extern "C" void sdk_free_buffer(uintptr_t, uint64_t buf_handle) {
    try {
        std::lock_guard<std::mutex> guard(g_buffers_mutex);
        g_buffers.erase(buf_handle);
    } catch (...) {
    }
}

extern "C" int32_t sdk_write_copy(
    uintptr_t,
    uint64_t sdk_model,
    const uint8_t* path,
    size_t path_len,
    const uint8_t* archive_path,
    size_t archive_path_len) {
    try {
        g_last_error.clear();
        if (!path || !path_len) return NARWHAL_OMF_MALFORMED;
        const auto core = lookup_core(sdk_model);
        if (!core || !core->model) {
            set_last_error("native write failed: mirror model unavailable");
            return NARWHAL_OMF_STALE;
        }
        const std::string target(reinterpret_cast<const char*>(path), path_len);
        const std::string written_for = (archive_path && archive_path_len)
            ? std::string(reinterpret_cast<const char*>(archive_path), archive_path_len)
            : target;
        std::unique_ptr<ONX_Model> write_model;
        {
            std::shared_lock<std::shared_mutex> read_lock(core->lock);
            write_model = clone_for_private_write(*core->model, core->source_bytes, nullptr);
        }
        write_model_to_file(*write_model, target, written_for);
        return NARWHAL_OMF_OK;
    } catch (const std::exception& exc) {
        set_last_error(exc.what());
        return NARWHAL_OMF_FAILED;
    } catch (...) {
        set_last_error("native write failed: unknown C++ exception");
        return NARWHAL_OMF_FAILED;
    }
}

extern "C" void sdk_destroy_model(uintptr_t, uint64_t sdk_model) {
    try {
        std::shared_ptr<OwnedMirrorCore> dead;
        {
            std::lock_guard<std::mutex> guard(g_models_mutex);
            const auto it = g_models.find(sdk_model);
            if (it != g_models.end()) {
                dead = std::move(it->second);
                g_models.erase(it);
            }
        }
    } catch (...) {
    }
}

const narwhal_owned_mirror_backend_v1_t kSdkBackend = {
    NARWHAL_OMF_ABI_VERSION,
    static_cast<uint32_t>(sizeof(narwhal_owned_mirror_backend_v1_t)),
    0,
    sdk_open_model,
    sdk_read_records,
    sdk_free_buffer,
    sdk_write_copy,
    sdk_destroy_model,
    0,
};

struct SdkBackendRegistrar {
    SdkBackendRegistrar() {
        (void)nwm_owned_mirror_register_backend(&kSdkBackend);
    }
};

const SdkBackendRegistrar g_sdk_backend_registrar;

}  // namespace

// C++ bridge helpers used by mirror.cpp (no Python types in any signature).
void nwm_owned_mirror_sdk_set_hooks(
    std::vector<unsigned char> (*records_fn)(const ONX_Model&),
    std::unique_ptr<ONX_Model> (*clone_fn)(const ONX_Model&)) {
    std::call_once(g_hooks_once, [records_fn, clone_fn]() {
        g_records_hook.store(records_fn, std::memory_order_release);
        g_clone_hook.store(clone_fn, std::memory_order_release);
    });
}

std::shared_ptr<ONX_Model> nwm_owned_mirror_sdk_borrow_model(uint64_t token) {
    uint64_t sdk_model = 0;
    if (nwm_owned_mirror_sdk_model_for_token(token, &sdk_model) != NARWHAL_OMF_OK) {
        return nullptr;
    }
    const auto core = lookup_core(sdk_model);
    return core ? core->model : nullptr;
}

void nwm_owned_mirror_sdk_write_private(
    const ONX_Model& source,
    const std::string& target,
    const std::string& written_for,
    std::unique_ptr<ONX_Model> (*clone_fn)(const ONX_Model&)) {
    ensure_opennurbs_started();
    auto write_model = clone_for_private_write(source, {}, clone_fn);
    write_model_to_file(*write_model, target, written_for);
}

std::string nwm_owned_mirror_last_error() {
    return g_last_error;
}

// Native C++ SDK self-test callable without initializing CPython.
extern "C" NWM_OMF_EXPORT int nwm_test_owned_mirror_facade_sdk(const char* work_dir) {
    try {
        if (!work_dir || !*work_dir) return __LINE__;
        ensure_opennurbs_started();
        (void)nwm_owned_mirror_register_backend(&kSdkBackend);

        const std::string dir(work_dir);
        const std::string empty_path = dir + "/omf_empty.3dm";
        const std::string cyl_path = dir + "/omf_cylinder.3dm";
        const std::string copy_path = dir + "/omf_cylinder_copy.3dm";

        // 1. Write synthetic empty and cylinder .3dm fixtures directly via openNURBS.
        {
            ONX_Model empty;
            if (!empty.Write(empty_path.c_str(), 8)) return __LINE__;
        }
        const ON_UUID cyl_id = ON_UuidFromString("44444444-1111-2222-3333-000000000001");
        {
            ONX_Model cyl_doc;
            cyl_doc.m_properties.m_Application.m_application_name = L"Narwhal3D-OMF-Test";
            auto layer = std::make_unique<ON_Layer>();
            layer->SetId();
            layer->SetName(L"Default");
            if (cyl_doc.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
            layer.release();

            const ON_Cylinder cylinder(ON_Circle(ON_Plane::World_xy, 2.0), 5.0);
            auto* brep = ON_BrepCylinder(cylinder, true, true);
            if (!brep) return __LINE__;
            auto* attrs = new ON_3dmObjectAttributes();
            attrs->m_uuid = cyl_id;
            attrs->m_name = L"ExactCylinder";
            attrs->m_layer_index = 0;
            if (cyl_doc.AddManagedModelGeometryComponent(brep, attrs).IsEmpty()) return __LINE__;
            if (!cyl_doc.Write(cyl_path.c_str(), 8)) return __LINE__;
        }

        // 2. Open empty & cylinder without initializing CPython (backend = nullptr uses SDK backend).
        auto open_path = [](const std::string& p, narwhal_owned_mirror_open_result_v1_t* res) -> int32_t {
            narwhal_owned_mirror_open_request_v1_t req{};
            req.abi_version = NARWHAL_OMF_ABI_VERSION;
            req.record_size = static_cast<uint32_t>(sizeof(req));
            req.path = reinterpret_cast<const uint8_t*>(p.data());
            req.path_len = static_cast<uint64_t>(p.size());
            return narwhal_owned_mirror_facade_open_v1(&req, res);
        };

        narwhal_owned_mirror_open_result_v1_t empty_res{};
        if (open_path(empty_path, &empty_res) != NARWHAL_OMF_OK || empty_res.token == 0) return __LINE__;
        narwhal_owned_mirror_open_result_v1_t cyl_res{};
        if (open_path(cyl_path, &cyl_res) != NARWHAL_OMF_OK || cyl_res.token == 0) return __LINE__;

        // 3. Capacity query & insufficient buffer untouched check on cylinder records.
        auto read_all = [](uint64_t token, Bytes& out, narwhal_owned_mirror_records_header_v1_t& hdr) -> bool {
            uint64_t needed = 0;
            narwhal_owned_mirror_records_request_v1_t q{};
            q.abi_version = NARWHAL_OMF_ABI_VERSION;
            q.record_size = static_cast<uint32_t>(sizeof(q));
            q.token = token;
            q.required_len = &needed;
            if (narwhal_owned_mirror_facade_records_v1(&q) != NARWHAL_OMF_CAPACITY) return false;
            if (needed <= sizeof(hdr)) return false;

            Bytes canary(static_cast<size_t>(needed - 1), 0xA5);
            uint64_t needed_again = 0;
            q.output = canary.data();
            q.capacity = static_cast<uint64_t>(canary.size());
            q.required_len = &needed_again;
            if (narwhal_owned_mirror_facade_records_v1(&q) != NARWHAL_OMF_CAPACITY) return false;
            if (needed_again != needed) return false;
            for (unsigned char b : canary) if (b != 0xA5) return false;

            out.assign(static_cast<size_t>(needed), 0);
            uint64_t written = 0;
            q.output = out.data();
            q.capacity = static_cast<uint64_t>(out.size());
            q.required_len = &written;
            if (narwhal_owned_mirror_facade_records_v1(&q) != NARWHAL_OMF_OK) return false;
            if (written != needed) return false;
            std::memcpy(&hdr, out.data(), sizeof(hdr));
            return hdr.abi_version == NARWHAL_OMF_ABI_VERSION && hdr.record_size == sizeof(hdr);
        };

        Bytes empty_buf, cyl_before;
        narwhal_owned_mirror_records_header_v1_t empty_hdr{}, cyl_hdr{};
        if (!read_all(empty_res.token, empty_buf, empty_hdr)) return __LINE__;
        if (!read_all(cyl_res.token, cyl_before, cyl_hdr)) return __LINE__;
        if (empty_hdr.object_count != 0 || cyl_hdr.object_count != 1) return __LINE__;

        // Snapshot source ONX_Model properties before write_copy.
        const auto src_model = nwm_owned_mirror_sdk_borrow_model(cyl_res.token);
        if (!src_model) return __LINE__;
        const Bytes props_before = archive_pod(src_model->m_properties);
        const int src_userdata_before = src_model->m_userdata_table.Count();

        // 4. Write private copy and verify source revision/properties/records unchanged.
        {
            narwhal_owned_mirror_write_copy_request_v1_t w{};
            w.abi_version = NARWHAL_OMF_ABI_VERSION;
            w.record_size = static_cast<uint32_t>(sizeof(w));
            w.token = cyl_res.token;
            w.path = reinterpret_cast<const uint8_t*>(copy_path.data());
            w.path_len = static_cast<uint64_t>(copy_path.size());
            if (narwhal_owned_mirror_facade_write_copy_v1(&w) != NARWHAL_OMF_OK) return __LINE__;
        }

        if (archive_pod(src_model->m_properties) != props_before) return __LINE__;
        if (src_model->m_userdata_table.Count() != src_userdata_before) return __LINE__;
        Bytes cyl_after;
        narwhal_owned_mirror_records_header_v1_t cyl_hdr_after{};
        if (!read_all(cyl_res.token, cyl_after, cyl_hdr_after)) return __LINE__;
        if (cyl_hdr_after.stream_len != cyl_hdr.stream_len ||
            std::memcmp(cyl_hdr_after.stream_sha256, cyl_hdr.stream_sha256, 32) != 0 ||
            cyl_after != cyl_before) {
            return __LINE__;
        }

        // 5. Reopen copy independently with openNURBS and via open_v1: cylinder remains 3 faces (2 planes, 1 cylinder).
        {
            ONX_Model reopened;
            if (!reopened.Read(copy_path.c_str())) return __LINE__;
            ONX_ModelComponentIterator it(reopened, ON_ModelComponent::Type::ModelGeometry);
            int obj_count = 0;
            for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
                ++obj_count;
                const auto* geom_comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
                if (!geom_comp) return __LINE__;
                const auto* brep = ON_Brep::Cast(geom_comp->Geometry(nullptr));
                if (!brep || brep->m_F.Count() != 3) return __LINE__;
                int planes = 0, cylinders = 0;
                for (int f = 0; f < brep->m_F.Count(); ++f) {
                    const ON_Surface* s = brep->m_F[f].SurfaceOf();
                    if (!s) return __LINE__;
                    if (s->IsPlanar(nullptr, 1e-6)) ++planes;
                    if (s->IsCylinder(nullptr, 1e-6)) ++cylinders;
                }
                if (planes != 2 || cylinders != 1) return __LINE__;
            }
            if (obj_count != 1) return __LINE__;
        }
        narwhal_owned_mirror_open_result_v1_t copy_res{};
        if (open_path(copy_path, &copy_res) != NARWHAL_OMF_OK || copy_res.token == 0) return __LINE__;
        if (narwhal_owned_mirror_facade_close_v1(copy_res.token) != NARWHAL_OMF_OK) return __LINE__;

        // 6. Close-and-drain with active read lease + slot reuse stale token rejection.
        narwhal_owned_mirror_retain_request_v1_t ret_req{};
        ret_req.abi_version = NARWHAL_OMF_ABI_VERSION;
        ret_req.record_size = static_cast<uint32_t>(sizeof(ret_req));
        ret_req.owner_token = cyl_res.token;
        narwhal_owned_mirror_retain_result_v1_t ret_res{};
        if (narwhal_owned_mirror_facade_retain_v1(&ret_req, &ret_res) != NARWHAL_OMF_OK) return __LINE__;

        if (narwhal_owned_mirror_facade_close_v1(cyl_res.token) != NARWHAL_OMF_BUSY) return __LINE__;
        {
            uint64_t dummy_len = 0;
            narwhal_owned_mirror_records_request_v1_t q{};
            q.abi_version = NARWHAL_OMF_ABI_VERSION;
            q.record_size = static_cast<uint32_t>(sizeof(q));
            q.token = cyl_res.token;
            q.required_len = &dummy_len;
            if (narwhal_owned_mirror_facade_records_v1(&q) != NARWHAL_OMF_CLOSED) return __LINE__;
        }
        Bytes lease_buf;
        narwhal_owned_mirror_records_header_v1_t lease_hdr{};
        if (!read_all(ret_res.lease_token, lease_buf, lease_hdr)) return __LINE__;
        if (narwhal_owned_mirror_facade_close_v1(ret_res.lease_token) != NARWHAL_OMF_OK) return __LINE__;
        if (narwhal_owned_mirror_facade_close_v1(cyl_res.token) != NARWHAL_OMF_STALE) return __LINE__;

        if (narwhal_owned_mirror_facade_close_v1(empty_res.token) != NARWHAL_OMF_OK) return __LINE__;
        narwhal_owned_mirror_open_result_v1_t reused{};
        if (open_path(empty_path, &reused) != NARWHAL_OMF_OK) return __LINE__;
        if ((reused.token & 0xFFFFu) != (empty_res.token & 0xFFFFu)) return __LINE__;
        if (narwhal_owned_mirror_facade_close_v1(empty_res.token) != NARWHAL_OMF_STALE) return __LINE__;
        if (narwhal_owned_mirror_facade_close_v1(reused.token) != NARWHAL_OMF_OK) return __LINE__;

        return 0;
    } catch (...) {
        return -1;
    }
}
