// SPDX-License-Identifier: GPL-3.0-or-later
//
// A1 resources (#671): C++ openNURBS SDK glue for exact embedded-file/image
// bundle enumeration, export, and private replacement.
//
// Ownership and boundary rules (OURS policy):
// - Operates solely on caller-supplied in-memory .3dm archives and private
//   ONX_Model instances; never mutates any live document and never requires
//   CPython initialization.
// - Never reads arbitrary external filesystem paths to satisfy missing
//   resources; every referenced texture/image must resolve within the bundle.
// - Reuses mirror.cpp's ON_EmbeddedFile archive-family / CompressedLength /
//   userdata / Error() refusal rules and ON_Bitmap RTTI casting.
// - Rust (`src/resource_bundle.rs`) owns byte admission, identity/reference
//   records, and token lifetimes.

#include "opennurbs.h"
#include "opennurbs_extensions.h"
#include "include/narwhal_resource_bundle.h"

#include <algorithm>
#include <cctype>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <exception>
#include <limits>
#include <memory>
#include <mutex>
#include <new>
#include <stdexcept>
#include <string>
#include <vector>

#if defined(__GNUC__) || defined(__clang__)
#define NARWHAL_SDK_EXPORT __attribute__((visibility("default")))
#else
#define NARWHAL_SDK_EXPORT
#endif

extern "C" {
int32_t narwhal_resource_bundle_sdk_begin_extract_v1(
    uint64_t budget_bytes,
    uint64_t* epoch_out,
    uint64_t* available_out);
int32_t narwhal_resource_bundle_sdk_commit_extract_v1(
    uint64_t expected_epoch,
    const narwhal_resource_bundle_extract_v1_t* request,
    uint64_t* token);
void narwhal_resource_bundle_test_store_enter_v1(void);
void narwhal_resource_bundle_test_store_exit_v1(void);
}

namespace {

constexpr size_t kMaxArchiveBytes = 512u * 1024u * 1024u;
constexpr int kWrite3dmVersion = 8;

using Bytes = std::vector<uint8_t>;

struct UnsupportedError : public std::runtime_error {
    using std::runtime_error::runtime_error;
};

struct LimitError : public std::runtime_error {
    using std::runtime_error::runtime_error;
};

struct AbsentError : public std::runtime_error {
    using std::runtime_error::runtime_error;
};

void ensure_on_begin() {
    static std::once_flag once;
    std::call_once(once, []() { ON::Begin(); });
}

bool has_edge_whitespace(const std::string& s) {
    if (s.empty()) return false;
    return std::isspace(static_cast<unsigned char>(s.front())) != 0 ||
           std::isspace(static_cast<unsigned char>(s.back())) != 0;
}

bool spans_overlap(const void* a, size_t a_len, const void* b, size_t b_len) {
    if (!a || !b || a_len == 0 || b_len == 0) return false;
    const auto a_start = reinterpret_cast<std::uintptr_t>(a);
    const auto b_start = reinterpret_cast<std::uintptr_t>(b);
    const std::uintptr_t a_end = (a_start <= std::numeric_limits<std::uintptr_t>::max() - a_len)
                                     ? (a_start + a_len)
                                     : std::numeric_limits<std::uintptr_t>::max();
    const std::uintptr_t b_end = (b_start <= std::numeric_limits<std::uintptr_t>::max() - b_len)
                                     ? (b_start + b_len)
                                     : std::numeric_limits<std::uintptr_t>::max();
    return a_start < b_end && b_start < a_end;
}

template <typename T>
bool is_aligned_for(const T* ptr) {
    return (reinterpret_cast<std::uintptr_t>(ptr) % alignof(T)) == 0;
}

void write_error_msg(uint8_t* out, size_t cap, const char* msg) {
    if (!out || cap == 0 || !msg) return;
    const size_t len = std::strlen(msg);
    const size_t copy = std::min(len, cap - 1);
    if (copy > 0) std::memcpy(out, msg, copy);
    out[copy] = '\0';
}

Bytes utf8_of(const ON_wString& text) {
    const ON_String s(text);
    if (!s.Array() || s.Length() <= 0) return {};
    const auto* ptr = reinterpret_cast<const uint8_t*>(s.Array());
    return Bytes(ptr, ptr + static_cast<size_t>(s.Length()));
}

ON_wString wide_from_utf8(const uint8_t* data, size_t len) {
    if (!data) {
        if (len != 0) throw std::runtime_error("null UTF-8 string span");
        return ON_wString::EmptyString;
    }
    if (len == 0) return ON_wString::EmptyString;
    if (std::memchr(data, '\0', len) != nullptr) {
        throw std::runtime_error("embedded NUL byte in UTF-8 string");
    }
    const std::string s(reinterpret_cast<const char*>(data), len);
    return ON_wString(s.c_str());
}

bool is_absolute_path_utf8(const std::string& path) {
    if (path.empty()) return false;
    if (path[0] == '/' || path[0] == '\\') return true;
    return path.size() >= 3 &&
           std::isalpha(static_cast<unsigned char>(path[0])) != 0 &&
           path[1] == ':' &&
           (path[2] == '/' || path[2] == '\\');
}

Bytes file_reference_path_utf8(const ON_FileReference& ref) {
    const ON_wString& full = ref.FullPath();
    if (!full.IsEmpty()) return utf8_of(full);
    return utf8_of(ref.RelativePath());
}

ON_FileReference make_file_reference(const uint8_t* data, size_t len) {
    ON_FileReference file_ref;
    if (!data || len == 0) return file_ref;
    const ON_wString wide = wide_from_utf8(data, len);
    const std::string utf8(reinterpret_cast<const char*>(data), len);
    if (is_absolute_path_utf8(utf8)) {
        file_ref.SetFullPath(static_cast<const wchar_t*>(wide), false);
    } else {
        file_ref.SetRelativePath(static_cast<const wchar_t*>(wide));
    }
    return file_ref;
}

void uuid_to_bytes(const ON_UUID& id, uint8_t out[16]) {
    out[0] = static_cast<uint8_t>(id.Data1 >> 24);
    out[1] = static_cast<uint8_t>(id.Data1 >> 16);
    out[2] = static_cast<uint8_t>(id.Data1 >> 8);
    out[3] = static_cast<uint8_t>(id.Data1);
    out[4] = static_cast<uint8_t>(id.Data2 >> 8);
    out[5] = static_cast<uint8_t>(id.Data2);
    out[6] = static_cast<uint8_t>(id.Data3 >> 8);
    out[7] = static_cast<uint8_t>(id.Data3);
    std::memcpy(out + 8, id.Data4, 8);
}

ON_UUID uuid_from_bytes(const uint8_t in[16]) {
    ON_UUID id{};
    id.Data1 = (static_cast<ON__UINT32>(in[0]) << 24) |
               (static_cast<ON__UINT32>(in[1]) << 16) |
               (static_cast<ON__UINT32>(in[2]) << 8) |
               static_cast<ON__UINT32>(in[3]);
    id.Data2 = static_cast<ON__UINT16>((static_cast<ON__UINT16>(in[4]) << 8) | in[5]);
    id.Data3 = static_cast<ON__UINT16>((static_cast<ON__UINT16>(in[6]) << 8) | in[7]);
    std::memcpy(id.Data4, in + 8, 8);
    return id;
}

std::string basename_lower(const std::string& path) {
    const size_t slash = path.find_last_of("/\\");
    std::string base = (slash == std::string::npos) ? path : path.substr(slash + 1);
    for (char& ch : base) {
        ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
    }
    return base;
}

uint32_t read_u32_le(const uint8_t* p) {
    return static_cast<uint32_t>(p[0]) |
           (static_cast<uint32_t>(p[1]) << 8) |
           (static_cast<uint32_t>(p[2]) << 16) |
           (static_cast<uint32_t>(p[3]) << 24);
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

uint64_t checked_add_u64(uint64_t a, uint64_t b) {
    if (a > std::numeric_limits<uint64_t>::max() - b) {
        throw LimitError("bundle byte accounting overflow");
    }
    return a + b;
}

struct OwnedEntry {
    uint32_t resource_kind = 0;
    uint32_t flags = 0;
    int32_t index = -1;
    uint32_t archive_family = 0;
    uint8_t id[16]{};
    uint64_t compressed_length = 0;
    Bytes component_name;
    Bytes filename;
    Bytes payload;
};

struct OwnedRef {
    uint32_t ref_kind = 0;
    int32_t owner_index = -1;
    int32_t resource_index = -1;
    uint8_t owner_id[16]{};
    uint8_t resource_id[16]{};
    Bytes slot_name;
    Bytes texture_filename;
};

struct DecodedBundle {
    uint64_t token = 0;
    uint64_t source_token = 0;
    std::vector<OwnedEntry> entries;
    std::vector<OwnedRef> refs;
};

uint32_t detect_embedded_archive_family(const ON_EmbeddedFile& source) {
    const size_t compressed = source.CompressedLength();
    if (compressed == 0) return NARWHAL_RESOURCE_ARCHIVE_LOADED;
    for (const int version : {80, 8, 5}) {
        ON_Write3dmBufferArchive out(0, kMaxArchiveBytes, version, ON::Version());
        if (!source.Write(out)) {
            throw std::runtime_error("cannot serialize embedded file for archive-family probe");
        }
        ON_EmbeddedFile probe;
        ON_Read3dmBufferArchive in(out.SizeOfArchive(), out.Buffer(), false, version, ON::Version());
        if (!probe.Read(in) || probe.Error() || in.CurrentPosition() != out.SizeOfArchive()) {
            throw std::runtime_error("cannot re-read embedded file for archive-family probe");
        }
        if (probe.CompressedLength() == compressed) {
            return static_cast<uint32_t>(version);
        }
    }
    throw UnsupportedError("embedded file compressed length is not reproducible in supported archive families");
}

Bytes read_embedded_payload(const ON_EmbeddedFile& file, uint64_t max_bytes) {
    if (static_cast<uint64_t>(file.Length()) > max_bytes) {
        throw LimitError("embedded file payload exceeds extraction budget");
    }
    ON_Buffer buffer;
    if (!file.SaveToBuffer(buffer) || !buffer.SeekFromStart(0)) {
        throw std::runtime_error("cannot save embedded file bytes to buffer");
    }
    const ON__UINT64 sz = buffer.Size();
    if (sz > kMaxArchiveBytes || sz > max_bytes) {
        throw LimitError("embedded file payload exceeds archive or bundle budget");
    }
    Bytes out(static_cast<size_t>(sz));
    if (!out.empty() && buffer.Read(out.size(), out.data()) != out.size()) {
        throw std::runtime_error("cannot read embedded file bytes from buffer");
    }
    return out;
}

std::unique_ptr<ON_EmbeddedFile> build_embedded_file(const OwnedEntry& entry) {
    const ON_wString filename = wide_from_utf8(entry.filename.data(), entry.filename.size());
    ON_Buffer buffer;
    if (!entry.payload.empty()) {
        if (buffer.Write(entry.payload.size(), entry.payload.data()) != entry.payload.size()) {
            throw std::runtime_error("cannot write replacement payload to ON_Buffer");
        }
    }
    if (!buffer.SeekFromStart(0)) {
        throw std::runtime_error("cannot rewind replacement ON_Buffer");
    }
    auto loaded = std::make_unique<ON_EmbeddedFile>();
    if (!loaded->LoadFromBuffer(buffer) || loaded->Error()) {
        throw std::runtime_error("ON_EmbeddedFile::LoadFromBuffer failed");
    }
    loaded->SetFilename(static_cast<const wchar_t*>(filename));

    std::unique_ptr<ON_EmbeddedFile> result;
    if (entry.archive_family == NARWHAL_RESOURCE_ARCHIVE_LOADED) {
        if (entry.compressed_length != 0) {
            throw std::runtime_error("loaded embedded file must have compressed_length == 0");
        }
        result = std::move(loaded);
    } else if (entry.archive_family == NARWHAL_RESOURCE_ARCHIVE_V5 ||
               entry.archive_family == NARWHAL_RESOURCE_ARCHIVE_V8 ||
               entry.archive_family == NARWHAL_RESOURCE_ARCHIVE_V80) {
        const int version = static_cast<int>(entry.archive_family);
        ON_Write3dmBufferArchive out(0, kMaxArchiveBytes, version, ON::Version());
        if (!loaded->Write(out)) {
            throw std::runtime_error("cannot serialize replacement embedded file");
        }
        auto reread = std::make_unique<ON_EmbeddedFile>();
        ON_Read3dmBufferArchive in(out.SizeOfArchive(), out.Buffer(), false, version, ON::Version());
        if (!reread->Read(in) || reread->Error() || in.CurrentPosition() != out.SizeOfArchive()) {
            throw std::runtime_error("cannot re-read replacement embedded file");
        }
        if (entry.compressed_length != 0 &&
            static_cast<uint64_t>(reread->CompressedLength()) != entry.compressed_length) {
            throw std::runtime_error("replacement embedded file compressed length mismatch");
        }
        reread->SetFilename(static_cast<const wchar_t*>(filename));
        result = std::move(reread);
    } else {
        throw UnsupportedError("unsupported archive_family for embedded file replacement");
    }

    if (!result->SetId(uuid_from_bytes(entry.id))) {
        throw std::runtime_error("cannot set embedded file UUID");
    }
    if ((entry.flags & NARWHAL_RESOURCE_FLAG_NAME_IS_SET) != 0) {
        const ON_wString name = wide_from_utf8(entry.component_name.data(), entry.component_name.size());
        if (!result->SetName(static_cast<const wchar_t*>(name))) {
            throw std::runtime_error("cannot set embedded file component name");
        }
    }
    return result;
}

std::unique_ptr<ON_EmbeddedBitmap> build_embedded_bitmap(const OwnedEntry& entry) {
    if (entry.payload.size() > static_cast<size_t>(std::numeric_limits<int>::max())) {
        throw LimitError("embedded bitmap exceeds int size limit");
    }
    auto image = std::make_unique<ON_EmbeddedBitmap>();
    if (!entry.payload.empty()) {
        image->Create(static_cast<int>(entry.payload.size()));
        auto* bits = static_cast<uint8_t*>(const_cast<void*>(image->m_buffer));
        if (!bits) {
            throw std::runtime_error("ON_EmbeddedBitmap::Create failed");
        }
        std::memcpy(bits, entry.payload.data(), entry.payload.size());
        image->m_buffer_crc32 = ON_CRC32(0, entry.payload.size(), bits);
    }
    if (!image->SetId(uuid_from_bytes(entry.id))) {
        throw std::runtime_error("cannot set image UUID");
    }
    if ((entry.flags & NARWHAL_RESOURCE_FLAG_NAME_IS_SET) != 0) {
        const ON_wString name = wide_from_utf8(entry.component_name.data(), entry.component_name.size());
        if (!image->SetName(static_cast<const wchar_t*>(name))) {
            throw std::runtime_error("cannot set image component name");
        }
    }
    if (!entry.filename.empty()) {
        image->SetFileReference(make_file_reference(entry.filename.data(), entry.filename.size()));
    }
    return image;
}

const OwnedEntry* match_resource(const std::vector<OwnedEntry>& entries, const std::string& path) {
    if (path.empty()) return nullptr;
    const OwnedEntry* exact_match = nullptr;
    for (const auto& entry : entries) {
        const std::string entry_path(reinterpret_cast<const char*>(entry.filename.data()), entry.filename.size());
        if (entry_path == path) {
            if (exact_match) {
                throw std::runtime_error("ambiguous exact resource filename match");
            }
            exact_match = &entry;
        }
    }
    if (exact_match) return exact_match;

    const std::string target_base = basename_lower(path);
    if (target_base.empty()) return nullptr;
    const OwnedEntry* base_match = nullptr;
    for (const auto& entry : entries) {
        const std::string entry_path(reinterpret_cast<const char*>(entry.filename.data()), entry.filename.size());
        if (basename_lower(entry_path) == target_base) {
            if (base_match) {
                throw std::runtime_error("ambiguous basename resource filename match");
            }
            base_match = &entry;
        }
    }
    return base_match;
}

bool render_content_has_filename(const ON_RenderContent& rc) {
    if (!utf8_of(rc.GetParameter(L"filename").AsString()).empty()) {
        return true;
    }
    auto it = rc.GetChildIterator();
    for (const ON_RenderContent* child = it.GetNextChild(); child; child = it.GetNextChild()) {
        if (render_content_has_filename(*child)) return true;
    }
    return false;
}

DecodedBundle decode_bundle(const Bytes& data) {
    if (data.size() < NARWHAL_RESOURCE_BUNDLE_HEADER_SIZE) {
        throw std::runtime_error("truncated resource bundle header");
    }
    if (read_u32_le(data.data()) != NARWHAL_RESOURCE_BUNDLE_ABI_VERSION ||
        read_u32_le(data.data() + 4) != NARWHAL_RESOURCE_BUNDLE_HEADER_SIZE) {
        throw std::runtime_error("unsupported resource bundle header ABI");
    }
    if (std::memcmp(data.data() + 8, "NWRESB01", 8) != 0) {
        throw std::runtime_error("invalid resource bundle magic");
    }
    DecodedBundle out;
    out.token = read_u64_le(data.data() + 16);
    out.source_token = read_u64_le(data.data() + 24);
    const uint64_t entry_count = read_u64_le(data.data() + 32);
    const uint64_t ref_count = read_u64_le(data.data() + 40);
    const uint64_t total_bundle_bytes = read_u64_le(data.data() + 56);
    if (total_bundle_bytes != data.size()) {
        throw std::runtime_error("resource bundle byte length mismatch");
    }

    size_t at = NARWHAL_RESOURCE_BUNDLE_HEADER_SIZE;
    for (uint64_t i = 0; i < entry_count; ++i) {
        if (data.size() - at < NARWHAL_RESOURCE_ENTRY_PREFIX_SIZE) {
            throw std::runtime_error("truncated resource entry prefix");
        }
        const uint8_t* p = data.data() + at;
        if (read_u32_le(p) != NARWHAL_RESOURCE_BUNDLE_ABI_VERSION) {
            throw std::runtime_error("unsupported resource entry ABI");
        }
        const uint32_t rec_size = read_u32_le(p + 4);
        if (rec_size < NARWHAL_RESOURCE_ENTRY_PREFIX_SIZE || rec_size > data.size() - at) {
            throw std::runtime_error("invalid resource entry record size");
        }
        if (read_u32_le(p + 8) != NARWHAL_RESOURCE_RECORD_ENTRY) {
            throw std::runtime_error("unexpected record kind for entry");
        }
        OwnedEntry entry;
        entry.resource_kind = read_u32_le(p + 12);
        entry.flags = read_u32_le(p + 16);
        entry.index = read_i32_le(p + 20);
        std::memcpy(entry.id, p + 24, 16);
        entry.archive_family = read_u32_le(p + 40);
        entry.compressed_length = read_u64_le(p + 48);
        const uint64_t comp_len = read_u64_le(p + 56);
        const uint64_t file_len = read_u64_le(p + 64);
        const uint64_t pay_len = read_u64_le(p + 72);
        if (comp_len > rec_size || file_len > rec_size || pay_len > rec_size ||
            NARWHAL_RESOURCE_ENTRY_PREFIX_SIZE + comp_len + file_len + pay_len != rec_size) {
            throw std::runtime_error("corrupt resource entry variable lengths");
        }
        const uint8_t* cursor = p + NARWHAL_RESOURCE_ENTRY_PREFIX_SIZE;
        entry.component_name.assign(cursor, cursor + static_cast<size_t>(comp_len));
        cursor += comp_len;
        entry.filename.assign(cursor, cursor + static_cast<size_t>(file_len));
        cursor += file_len;
        entry.payload.assign(cursor, cursor + static_cast<size_t>(pay_len));
        out.entries.push_back(std::move(entry));
        at += rec_size;
    }

    for (uint64_t i = 0; i < ref_count; ++i) {
        if (data.size() - at < NARWHAL_RESOURCE_REF_PREFIX_SIZE) {
            throw std::runtime_error("truncated resource reference prefix");
        }
        const uint8_t* p = data.data() + at;
        if (read_u32_le(p) != NARWHAL_RESOURCE_BUNDLE_ABI_VERSION) {
            throw std::runtime_error("unsupported resource reference ABI");
        }
        const uint32_t rec_size = read_u32_le(p + 4);
        if (rec_size < NARWHAL_RESOURCE_REF_PREFIX_SIZE || rec_size > data.size() - at) {
            throw std::runtime_error("invalid resource reference record size");
        }
        if (read_u32_le(p + 8) != NARWHAL_RESOURCE_RECORD_REF) {
            throw std::runtime_error("unexpected record kind for reference");
        }
        OwnedRef ref;
        ref.ref_kind = read_u32_le(p + 12);
        ref.owner_index = read_i32_le(p + 20);
        std::memcpy(ref.owner_id, p + 24, 16);
        std::memcpy(ref.resource_id, p + 40, 16);
        ref.resource_index = read_i32_le(p + 56);
        const uint64_t slot_len = read_u64_le(p + 64);
        const uint64_t tex_len = read_u64_le(p + 72);
        if (slot_len > rec_size || tex_len > rec_size ||
            NARWHAL_RESOURCE_REF_PREFIX_SIZE + slot_len + tex_len != rec_size) {
            throw std::runtime_error("corrupt resource reference variable lengths");
        }
        const uint8_t* cursor = p + NARWHAL_RESOURCE_REF_PREFIX_SIZE;
        ref.slot_name.assign(cursor, cursor + static_cast<size_t>(slot_len));
        cursor += slot_len;
        ref.texture_filename.assign(cursor, cursor + static_cast<size_t>(tex_len));
        out.refs.push_back(std::move(ref));
        at += rec_size;
    }

    if (at != data.size()) {
        throw std::runtime_error("trailing bytes in resource bundle");
    }
    return out;
}

void read_model_from_bytes(ONX_Model& model, const uint8_t* archive_bytes, size_t archive_len) {
    if (!archive_bytes || archive_len == 0 || archive_len > kMaxArchiveBytes) {
        throw std::runtime_error("invalid .3dm archive buffer");
    }
    ON_Read3dmBufferArchive archive(archive_len, archive_bytes, false, 0, 0);
    ON_wString read_messages;
    ON_TextLog read_log(read_messages);
    if (!model.Read(archive, 0, 0, &read_log) || archive.CriticalErrorCount() > 0) {
        const ON_String msg(read_messages);
        throw std::runtime_error(std::string("failed to read .3dm archive: ") +
                                 (msg.Array() ? msg.Array() : "unknown error"));
    }
}

Bytes write_model_to_bytes(const ONX_Model& model, int write_version) {
    ON_Write3dmBufferArchive archive(0, kMaxArchiveBytes, write_version, ON::Version());
    ON_wString write_messages;
    ON_TextLog write_log(write_messages);
    if (!const_cast<ONX_Model&>(model).Write(archive, write_version, &write_log)) {
        const ON_String msg(write_messages);
        throw std::runtime_error(std::string("failed to write .3dm archive: ") +
                                 (msg.Array() ? msg.Array() : "unknown error"));
    }
    const auto* ptr = static_cast<const uint8_t*>(archive.Buffer());
    const size_t size = archive.SizeOfArchive();
    if (!ptr || size == 0) {
        throw std::runtime_error("empty .3dm output buffer");
    }
    return Bytes(ptr, ptr + size);
}

int32_t extract_from_model(
    const ONX_Model& model,
    uint64_t budget_bytes,
    uint64_t expected_epoch,
    uint64_t* token) {
    if (budget_bytes > NARWHAL_RESOURCE_DEFAULT_BUNDLE_BUDGET) {
        return NARWHAL_RESOURCE_BUNDLE_LIMIT;
    }
    const uint64_t effective_budget =
        (budget_bytes == 0) ? NARWHAL_RESOURCE_DEFAULT_BUNDLE_BUDGET : budget_bytes;
    if (effective_budget < NARWHAL_RESOURCE_BUNDLE_HEADER_SIZE) {
        return NARWHAL_RESOURCE_BUNDLE_LIMIT;
    }

    uint64_t staged_bytes = NARWHAL_RESOURCE_BUNDLE_HEADER_SIZE;
    std::vector<OwnedEntry> entries;
    std::vector<OwnedRef> refs;

    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::EmbeddedFile);
        for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            if (entries.size() >= NARWHAL_RESOURCE_MAX_ENTRIES) {
                return NARWHAL_RESOURCE_BUNDLE_LIMIT;
            }
            const auto* file = dynamic_cast<const ON_EmbeddedFile*>(ref.ModelComponent());
            if (!file) throw std::runtime_error("unsupported embedded file component");
            if (file->Error()) throw std::runtime_error("an embedded file in error state is refused");
            if (file->FirstUserData()) return NARWHAL_RESOURCE_BUNDLE_UNSUPPORTED;

            OwnedEntry entry;
            entry.resource_kind = NARWHAL_RESOURCE_KIND_EMBEDDED_FILE;
            entry.flags = file->NameIsSet() ? NARWHAL_RESOURCE_FLAG_NAME_IS_SET : 0u;
            entry.index = file->Index();
            uuid_to_bytes(file->Id(), entry.id);
            entry.compressed_length = static_cast<uint64_t>(file->CompressedLength());
            if (file->NameIsSet() && file->NameAsPointer()) {
                entry.component_name = utf8_of(ON_wString(file->NameAsPointer()));
            }
            entry.filename = utf8_of(file->Filename());
            if (entry.component_name.size() > NARWHAL_RESOURCE_MAX_NAME_BYTES ||
                entry.filename.size() > NARWHAL_RESOURCE_MAX_NAME_BYTES) {
                return NARWHAL_RESOURCE_BUNDLE_LIMIT;
            }
            const uint64_t rec_head = checked_add_u64(
                NARWHAL_RESOURCE_ENTRY_PREFIX_SIZE,
                checked_add_u64(entry.component_name.size(), entry.filename.size()));
            const uint64_t after_head = checked_add_u64(staged_bytes, rec_head);
            if (after_head > effective_budget) {
                return NARWHAL_RESOURCE_BUNDLE_LIMIT;
            }
            if (static_cast<uint64_t>(file->Length()) > effective_budget - after_head) {
                return NARWHAL_RESOURCE_BUNDLE_LIMIT;
            }
            entry.archive_family = detect_embedded_archive_family(*file);
            entry.payload = read_embedded_payload(*file, effective_budget - after_head);
            staged_bytes = checked_add_u64(after_head, entry.payload.size());
            entries.push_back(std::move(entry));
        }
    }

    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::Image);
        for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            if (entries.size() >= NARWHAL_RESOURCE_MAX_ENTRIES) {
                return NARWHAL_RESOURCE_BUNDLE_LIMIT;
            }
            const auto* bitmap = dynamic_cast<const ON_Bitmap*>(ref.ModelComponent());
            if (!bitmap) throw std::runtime_error("unsupported image component");
            if (bitmap->FirstUserData()) return NARWHAL_RESOURCE_BUNDLE_UNSUPPORTED;
            const auto* embedded = dynamic_cast<const ON_EmbeddedBitmap*>(bitmap);
            if (!embedded) {
                throw UnsupportedError("non-embedded image is refused; external paths are never read");
            }
            OwnedEntry entry;
            entry.resource_kind = NARWHAL_RESOURCE_KIND_IMAGE;
            entry.flags = bitmap->NameIsSet() ? NARWHAL_RESOURCE_FLAG_NAME_IS_SET : 0u;
            entry.index = bitmap->Index();
            entry.archive_family = NARWHAL_RESOURCE_ARCHIVE_LOADED;
            uuid_to_bytes(bitmap->Id(), entry.id);
            entry.compressed_length = 0;
            if (bitmap->NameIsSet() && bitmap->NameAsPointer()) {
                entry.component_name = utf8_of(ON_wString(bitmap->NameAsPointer()));
            }
            entry.filename = file_reference_path_utf8(bitmap->FileReference());
            if (entry.component_name.size() > NARWHAL_RESOURCE_MAX_NAME_BYTES ||
                entry.filename.size() > NARWHAL_RESOURCE_MAX_NAME_BYTES) {
                return NARWHAL_RESOURCE_BUNDLE_LIMIT;
            }
            if (embedded->m_sizeof_buffer < 0) {
                throw std::runtime_error("negative embedded bitmap buffer size");
            }
            const uint64_t pay_len = static_cast<uint64_t>(embedded->m_sizeof_buffer);
            const uint64_t rec_head = checked_add_u64(
                NARWHAL_RESOURCE_ENTRY_PREFIX_SIZE,
                checked_add_u64(entry.component_name.size(), entry.filename.size()));
            const uint64_t rec_total = checked_add_u64(rec_head, pay_len);
            const uint64_t next_staged = checked_add_u64(staged_bytes, rec_total);
            if (next_staged > effective_budget) {
                return NARWHAL_RESOURCE_BUNDLE_LIMIT;
            }
            if (embedded->m_sizeof_buffer > 0) {
                if (!embedded->m_buffer) throw std::runtime_error("embedded bitmap buffer is null");
                const auto* buf = static_cast<const uint8_t*>(embedded->m_buffer);
                entry.payload.assign(buf, buf + static_cast<size_t>(embedded->m_sizeof_buffer));
            }
            staged_bytes = next_staged;
            entries.push_back(std::move(entry));
        }
    }

    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::RenderMaterial);
        for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* mat = dynamic_cast<const ON_Material*>(ref.ModelComponent());
            if (!mat) throw std::runtime_error("unsupported material component");
            for (int i = 0; i < mat->m_textures.Count(); ++i) {
                const ON_Texture& tex = mat->m_textures[i];
                const Bytes tex_path_bytes = file_reference_path_utf8(tex.m_image_file_reference);
                if (tex.m_type != ON_Texture::TYPE::bitmap_texture) {
                    if (!tex_path_bytes.empty()) {
                        return NARWHAL_RESOURCE_BUNDLE_UNSUPPORTED;
                    }
                    continue;
                }
                const std::string tex_path(reinterpret_cast<const char*>(tex_path_bytes.data()),
                                           tex_path_bytes.size());
                if (tex_path.empty()) continue;
                if (refs.size() >= NARWHAL_RESOURCE_MAX_REFS) {
                    return NARWHAL_RESOURCE_BUNDLE_LIMIT;
                }
                const OwnedEntry* matched = match_resource(entries, tex_path);
                if (!matched) {
                    return NARWHAL_RESOURCE_BUNDLE_ABSENT;
                }
                OwnedRef rec;
                rec.ref_kind = NARWHAL_RESOURCE_REF_MATERIAL_BITMAP;
                rec.owner_index = mat->Index();
                rec.resource_index = matched->index;
                uuid_to_bytes(mat->Id(), rec.owner_id);
                std::memcpy(rec.resource_id, matched->id, 16);
                const std::string slot = "bitmap-texture:" + std::to_string(i);
                rec.slot_name.assign(slot.begin(), slot.end());
                rec.texture_filename = tex_path_bytes;
                if (rec.slot_name.size() > NARWHAL_RESOURCE_MAX_NAME_BYTES ||
                    rec.texture_filename.size() > NARWHAL_RESOURCE_MAX_NAME_BYTES) {
                    return NARWHAL_RESOURCE_BUNDLE_LIMIT;
                }
                const uint64_t rec_total = checked_add_u64(
                    NARWHAL_RESOURCE_REF_PREFIX_SIZE,
                    checked_add_u64(rec.slot_name.size(), rec.texture_filename.size()));
                const uint64_t next_staged = checked_add_u64(staged_bytes, rec_total);
                if (next_staged > effective_budget) {
                    return NARWHAL_RESOURCE_BUNDLE_LIMIT;
                }
                staged_bytes = next_staged;
                refs.push_back(std::move(rec));
            }
        }
    }

    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::RenderContent);
        for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* rc = dynamic_cast<const ON_RenderContent*>(ref.ModelComponent());
            if (!rc) throw std::runtime_error("unsupported render content component");
            if (render_content_has_filename(*rc)) {
                return NARWHAL_RESOURCE_BUNDLE_UNSUPPORTED;
            }
        }
    }

    std::vector<narwhal_resource_entry_input_v1_t> entry_inputs(entries.size());
    for (size_t i = 0; i < entries.size(); ++i) {
        const auto& src = entries[i];
        auto& dst = entry_inputs[i];
        dst.abi_version = NARWHAL_RESOURCE_BUNDLE_ABI_VERSION;
        dst.record_size = sizeof(narwhal_resource_entry_input_v1_t);
        dst.resource_kind = src.resource_kind;
        dst.flags = src.flags;
        dst.index = src.index;
        dst.archive_family = src.archive_family;
        std::memcpy(dst.id, src.id, 16);
        dst.compressed_length = src.compressed_length;
        dst.component_name = src.component_name.empty() ? nullptr : src.component_name.data();
        dst.component_name_len = src.component_name.size();
        dst.filename = src.filename.empty() ? nullptr : src.filename.data();
        dst.filename_len = src.filename.size();
        dst.payload = src.payload.empty() ? nullptr : src.payload.data();
        dst.payload_len = src.payload.size();
    }

    std::vector<narwhal_resource_ref_input_v1_t> ref_inputs(refs.size());
    for (size_t i = 0; i < refs.size(); ++i) {
        const auto& src = refs[i];
        auto& dst = ref_inputs[i];
        dst.abi_version = NARWHAL_RESOURCE_BUNDLE_ABI_VERSION;
        dst.record_size = sizeof(narwhal_resource_ref_input_v1_t);
        dst.ref_kind = src.ref_kind;
        dst.flags = 0;
        dst.owner_index = src.owner_index;
        dst.resource_index = src.resource_index;
        std::memcpy(dst.owner_id, src.owner_id, 16);
        std::memcpy(dst.resource_id, src.resource_id, 16);
        dst.slot_name = src.slot_name.empty() ? nullptr : src.slot_name.data();
        dst.slot_name_len = src.slot_name.size();
        dst.texture_filename = src.texture_filename.empty() ? nullptr : src.texture_filename.data();
        dst.texture_filename_len = src.texture_filename.size();
    }

    narwhal_resource_bundle_extract_v1_t req{};
    req.abi_version = NARWHAL_RESOURCE_BUNDLE_ABI_VERSION;
    req.record_size = sizeof(req);
    req.flags = 0;
    req.reserved = 0;
    req.budget_bytes = budget_bytes;
    req.entries = entry_inputs.empty() ? nullptr : entry_inputs.data();
    req.entry_count = entry_inputs.size();
    req.entries_byte_len = entry_inputs.size() * sizeof(narwhal_resource_entry_input_v1_t);
    req.references = ref_inputs.empty() ? nullptr : ref_inputs.data();
    req.reference_count = ref_inputs.size();
    req.references_byte_len = ref_inputs.size() * sizeof(narwhal_resource_ref_input_v1_t);

    return narwhal_resource_bundle_sdk_commit_extract_v1(expected_epoch, &req, token);
}

void remove_all_of_type(ONX_Model& model, ON_ModelComponent::Type type) {
    std::vector<ON_UUID> ids;
    {
        ONX_ModelComponentIterator it(model, type);
        for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* comp = ref.ModelComponent();
            if (comp) ids.push_back(comp->Id());
        }
    }
    for (const ON_UUID& id : ids) {
        if (model.RemoveModelComponent(type, id).IsEmpty()) {
            throw std::runtime_error("cannot remove prior resource component");
        }
    }
}

int resolve_material_bitmap_slot(const ON_Material& mat, const Bytes& slot_bytes) {
    const std::string slot(reinterpret_cast<const char*>(slot_bytes.data()), slot_bytes.size());
    constexpr const char kIndexedPrefix[] = "bitmap-texture:";
    constexpr size_t kIndexedPrefixLen = sizeof(kIndexedPrefix) - 1;
    if (slot == "bitmap-texture") {
        int found = -1;
        for (int i = 0; i < mat.m_textures.Count(); ++i) {
            if (mat.m_textures[i].m_type == ON_Texture::TYPE::bitmap_texture) {
                if (found >= 0) {
                    throw std::runtime_error("ambiguous unindexed bitmap-texture slot on material");
                }
                found = i;
            }
        }
        if (found < 0) {
            throw std::runtime_error("material has no bitmap_texture slot");
        }
        return found;
    }
    if (slot.size() > kIndexedPrefixLen &&
        slot.compare(0, kIndexedPrefixLen, kIndexedPrefix) == 0) {
        const std::string idx_str = slot.substr(kIndexedPrefixLen);
        uint64_t parsed = 0;
        for (char ch : idx_str) {
            if (ch < '0' || ch > '9') {
                throw std::runtime_error("invalid bitmap-texture slot index");
            }
            const uint64_t digit = static_cast<uint64_t>(ch - '0');
            if (parsed > (static_cast<uint64_t>(std::numeric_limits<int>::max()) - digit) / 10u) {
                throw std::runtime_error("bitmap-texture slot index overflow");
            }
            parsed = parsed * 10u + digit;
        }
        const int idx = static_cast<int>(parsed);
        if (idx < 0 || idx >= mat.m_textures.Count() ||
            mat.m_textures[idx].m_type != ON_Texture::TYPE::bitmap_texture) {
            throw std::runtime_error("bitmap-texture slot index out of range or wrong texture type");
        }
        return idx;
    }
    throw UnsupportedError("unsupported material texture slot name");
}

int apply_bundle_to_private_model(ONX_Model& model, const DecodedBundle& bundle) {
    bool has_embedded_files = false;
    bool has_images = false;
    bool has_v80 = false;
    bool has_v5_or_v8 = false;
    for (const auto& entry : bundle.entries) {
        if (entry.resource_kind == NARWHAL_RESOURCE_KIND_EMBEDDED_FILE) {
            has_embedded_files = true;
            if (entry.archive_family == NARWHAL_RESOURCE_ARCHIVE_V80) {
                has_v80 = true;
            } else if (entry.archive_family == NARWHAL_RESOURCE_ARCHIVE_V5 ||
                       entry.archive_family == NARWHAL_RESOURCE_ARCHIVE_V8) {
                has_v5_or_v8 = true;
            }
        } else if (entry.resource_kind == NARWHAL_RESOURCE_KIND_IMAGE) {
            has_images = true;
        } else {
            throw UnsupportedError("unsupported resource kind in bundle");
        }
    }
    if (has_v80 && has_v5_or_v8) {
        throw UnsupportedError("cannot mix v80 and v5/v8 embedded file archive families in one .3dm write");
    }
    for (const auto& ref : bundle.refs) {
        if (ref.ref_kind != NARWHAL_RESOURCE_REF_MATERIAL_BITMAP) {
            throw UnsupportedError("unsupported resource reference kind in bundle");
        }
        const std::string tex_path(reinterpret_cast<const char*>(ref.texture_filename.data()),
                                   ref.texture_filename.size());
        if (!is_absolute_path_utf8(tex_path) && has_edge_whitespace(tex_path)) {
            throw std::runtime_error(
                "relative reference path has leading/trailing whitespace not preserved by ON_FileReference");
        }
        const OwnedEntry* matched = match_resource(bundle.entries, tex_path);
        if (!matched) {
            throw AbsentError("reference texture filename does not resolve within replacement bundle");
        }
        if (std::memcmp(matched->id, ref.resource_id, 16) != 0) {
            throw std::runtime_error(
                "renamed reference path collides with a different resource entry");
        }
    }

    // Refuse destination resources carrying userdata or error state before removal.
    if (has_embedded_files) {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::EmbeddedFile);
        for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* file = dynamic_cast<const ON_EmbeddedFile*>(ref.ModelComponent());
            if (!file) throw std::runtime_error("unsupported destination embedded file component");
            if (file->Error()) throw std::runtime_error("destination embedded file in error state");
            if (file->FirstUserData()) throw UnsupportedError("destination embedded file has userdata");
        }
        remove_all_of_type(model, ON_ModelComponent::Type::EmbeddedFile);
    }
    if (has_images) {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::Image);
        for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* bitmap = dynamic_cast<const ON_Bitmap*>(ref.ModelComponent());
            if (!bitmap) throw std::runtime_error("unsupported destination image component");
            if (bitmap->FirstUserData()) throw UnsupportedError("destination image has userdata");
            if (!dynamic_cast<const ON_EmbeddedBitmap*>(bitmap)) {
                throw UnsupportedError("destination non-embedded image is unsupported");
            }
        }
        remove_all_of_type(model, ON_ModelComponent::Type::Image);
    }

    // Insert entries sorted by declared `index` so component indices stay aligned.
    std::vector<const OwnedEntry*> sorted_files;
    std::vector<const OwnedEntry*> sorted_images;
    for (const auto& entry : bundle.entries) {
        if (entry.resource_kind == NARWHAL_RESOURCE_KIND_EMBEDDED_FILE) {
            sorted_files.push_back(&entry);
        } else if (entry.resource_kind == NARWHAL_RESOURCE_KIND_IMAGE) {
            sorted_images.push_back(&entry);
        }
    }
    const auto by_index = [](const OwnedEntry* a, const OwnedEntry* b) {
        return a->index < b->index;
    };
    std::sort(sorted_files.begin(), sorted_files.end(), by_index);
    std::sort(sorted_images.begin(), sorted_images.end(), by_index);

    for (const OwnedEntry* entry_ptr : sorted_files) {
        auto replacement = build_embedded_file(*entry_ptr);
        if (entry_ptr->index >= 0) {
            (void)replacement->SetIndex(entry_ptr->index);
        }
        if (model.AddModelComponentForExperts(replacement.get(), true, false, false).IsEmpty()) {
            throw std::runtime_error("cannot insert replacement embedded file component");
        }
        replacement.release();
    }
    for (const OwnedEntry* entry_ptr : sorted_images) {
        auto replacement = build_embedded_bitmap(*entry_ptr);
        if (entry_ptr->index >= 0) {
            (void)replacement->SetIndex(entry_ptr->index);
        }
        if (model.AddModelComponentForExperts(replacement.get(), true, false, false).IsEmpty()) {
            throw std::runtime_error("cannot insert replacement image component");
        }
        replacement.release();
    }

    struct ResolvedSlotUpdate {
        ON_Material* mat = nullptr;
        int slot_idx = -1;
        ON_UUID owner_id{};
        const OwnedRef* ref = nullptr;
    };
    std::vector<ResolvedSlotUpdate> updates;
    updates.reserve(bundle.refs.size());
    for (const auto& ref : bundle.refs) {
        const ON_UUID owner_id = uuid_from_bytes(ref.owner_id);
        ON_ModelComponentReference comp_ref =
            model.ComponentFromId(ON_ModelComponent::Type::RenderMaterial, owner_id);
        auto* mat = const_cast<ON_Material*>(dynamic_cast<const ON_Material*>(comp_ref.ModelComponent()));
        if (!mat) {
            throw AbsentError("referenced material UUID missing in private replacement model");
        }
        const int slot_idx = resolve_material_bitmap_slot(*mat, ref.slot_name);
        for (const auto& prev : updates) {
            if (prev.owner_id == owner_id && prev.slot_idx == slot_idx) {
                throw std::runtime_error("conflicting references target the same material bitmap slot");
            }
        }
        updates.push_back(ResolvedSlotUpdate{mat, slot_idx, owner_id, &ref});
    }
    for (const auto& upd : updates) {
        upd.mat->m_textures[upd.slot_idx].m_image_file_reference =
            make_file_reference(upd.ref->texture_filename.data(), upd.ref->texture_filename.size());
    }

    // Enforce consistent target state: reject destination-only dangling bitmap
    // slots or unsupported non-bitmap / RenderContent file references.
    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::RenderMaterial);
        for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* mat = dynamic_cast<const ON_Material*>(ref.ModelComponent());
            if (!mat) throw std::runtime_error("unsupported material component");
            for (int i = 0; i < mat->m_textures.Count(); ++i) {
                const ON_Texture& tex = mat->m_textures[i];
                const Bytes tex_path_bytes = file_reference_path_utf8(tex.m_image_file_reference);
                if (tex.m_type != ON_Texture::TYPE::bitmap_texture) {
                    if (!tex_path_bytes.empty()) {
                        throw UnsupportedError("non-bitmap texture paths are unsupported");
                    }
                    continue;
                }
                if (tex_path_bytes.empty()) continue;
                const std::string tex_path(reinterpret_cast<const char*>(tex_path_bytes.data()),
                                           tex_path_bytes.size());
                if (!match_resource(bundle.entries, tex_path)) {
                    throw AbsentError("destination material retains unbundled bitmap texture slot");
                }
            }
        }
    }
    {
        ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::RenderContent);
        for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* rc = dynamic_cast<const ON_RenderContent*>(ref.ModelComponent());
            if (!rc) throw std::runtime_error("unsupported render content component");
            if (render_content_has_filename(*rc)) {
                throw UnsupportedError("RenderContent filename references are unsupported");
            }
        }
    }

    return has_v80 ? 80 : kWrite3dmVersion;
}

struct SelfTestScope {
    uint64_t tokens[2]{0, 0};
    SelfTestScope() { narwhal_resource_bundle_test_store_enter_v1(); }
    ~SelfTestScope() {
        for (uint64_t t : tokens) {
            if (t != 0) (void)narwhal_resource_bundle_release_v1(t);
        }
        narwhal_resource_bundle_test_store_exit_v1();
    }
};

}  // namespace

extern "C" NARWHAL_SDK_EXPORT int32_t narwhal_resource_sdk_extract_3dm_v1(
    const uint8_t* archive_bytes,
    size_t archive_len,
    uint64_t budget_bytes,
    uint64_t* token,
    uint8_t* error_out,
    size_t error_cap) {
    if (!error_out && error_cap != 0) {
        return NARWHAL_RESOURCE_BUNDLE_INVALID;
    }
    if (!archive_bytes || archive_len == 0 || !token || !is_aligned_for(token)) {
        if (error_out && error_cap > 0 &&
            !spans_overlap(error_out, error_cap, archive_bytes, archive_len) &&
            !spans_overlap(error_out, error_cap, token, sizeof(uint64_t))) {
            write_error_msg(error_out, error_cap, "invalid arguments");
        }
        return NARWHAL_RESOURCE_BUNDLE_INVALID;
    }
    if (spans_overlap(error_out, error_cap, archive_bytes, archive_len) ||
        spans_overlap(error_out, error_cap, token, sizeof(uint64_t))) {
        return NARWHAL_RESOURCE_BUNDLE_INVALID;
    }
    if (spans_overlap(token, sizeof(uint64_t), archive_bytes, archive_len)) {
        write_error_msg(error_out, error_cap, "overlapping input/output spans");
        return NARWHAL_RESOURCE_BUNDLE_INVALID;
    }
    if (archive_len > kMaxArchiveBytes) {
        write_error_msg(error_out, error_cap, "archive exceeds 512 MiB limit");
        return NARWHAL_RESOURCE_BUNDLE_LIMIT;
    }

    uint64_t expected_epoch = 0;
    uint64_t store_available = 0;
    const int32_t begin_status =
        narwhal_resource_bundle_sdk_begin_extract_v1(budget_bytes, &expected_epoch, &store_available);
    if (begin_status != NARWHAL_RESOURCE_BUNDLE_OK) {
        write_error_msg(error_out, error_cap, "bundle extraction rejected by store lifecycle or budget");
        return begin_status;
    }

    try {
        ensure_on_begin();
        ONX_Model model;
        read_model_from_bytes(model, archive_bytes, archive_len);
        const int32_t status = extract_from_model(model, budget_bytes, expected_epoch, token);
        if (status != NARWHAL_RESOURCE_BUNDLE_OK) {
            write_error_msg(error_out, error_cap, "resource bundle admission refused");
        }
        return status;
    } catch (const LimitError& exc) {
        write_error_msg(error_out, error_cap, exc.what());
        return NARWHAL_RESOURCE_BUNDLE_LIMIT;
    } catch (const UnsupportedError& exc) {
        write_error_msg(error_out, error_cap, exc.what());
        return NARWHAL_RESOURCE_BUNDLE_UNSUPPORTED;
    } catch (const AbsentError& exc) {
        write_error_msg(error_out, error_cap, exc.what());
        return NARWHAL_RESOURCE_BUNDLE_ABSENT;
    } catch (const std::bad_alloc&) {
        write_error_msg(error_out, error_cap, "out of memory");
        return NARWHAL_RESOURCE_BUNDLE_LIMIT;
    } catch (const std::exception& exc) {
        write_error_msg(error_out, error_cap, exc.what());
        return NARWHAL_RESOURCE_BUNDLE_INVALID;
    } catch (...) {
        write_error_msg(error_out, error_cap, "unexpected C++ exception");
        return NARWHAL_RESOURCE_BUNDLE_PANIC;
    }
}

extern "C" NARWHAL_SDK_EXPORT int32_t narwhal_resource_sdk_replace_3dm_v1(
    const uint8_t* archive_bytes,
    size_t archive_len,
    uint64_t bundle_token,
    uint8_t* out_archive,
    size_t out_capacity,
    size_t* out_len,
    uint8_t* error_out,
    size_t error_cap) {
    if (!error_out && error_cap != 0) {
        return NARWHAL_RESOURCE_BUNDLE_INVALID;
    }
    const bool error_overlaps_any =
        spans_overlap(error_out, error_cap, archive_bytes, archive_len) ||
        spans_overlap(error_out, error_cap, out_archive, out_capacity) ||
        spans_overlap(error_out, error_cap, out_len, sizeof(size_t));
    if (error_overlaps_any) {
        return NARWHAL_RESOURCE_BUNDLE_INVALID;
    }
    if (!archive_bytes || archive_len == 0 || !out_len || !is_aligned_for(out_len) ||
        (!out_archive && out_capacity != 0)) {
        write_error_msg(error_out, error_cap, "invalid arguments");
        return NARWHAL_RESOURCE_BUNDLE_INVALID;
    }
    if (spans_overlap(out_len, sizeof(size_t), archive_bytes, archive_len) ||
        spans_overlap(out_len, sizeof(size_t), out_archive, out_capacity) ||
        spans_overlap(out_archive, out_capacity, archive_bytes, archive_len)) {
        write_error_msg(error_out, error_cap, "overlapping input/output spans");
        return NARWHAL_RESOURCE_BUNDLE_INVALID;
    }
    if (archive_len > kMaxArchiveBytes) {
        write_error_msg(error_out, error_cap, "archive exceeds 512 MiB limit");
        return NARWHAL_RESOURCE_BUNDLE_LIMIT;
    }

    try {
        ensure_on_begin();
        const int64_t needed = narwhal_resource_bundle_read_v1(bundle_token, nullptr, 0);
        if (needed < 0) {
            write_error_msg(error_out, error_cap, "bundle token read failed");
            return static_cast<int32_t>(-needed);
        }
        Bytes bundle_bytes(static_cast<size_t>(needed));
        const int64_t got = narwhal_resource_bundle_read_v1(bundle_token, bundle_bytes.data(), bundle_bytes.size());
        if (got != needed) {
            write_error_msg(error_out, error_cap, "bundle token changed during read");
            return got < 0 ? static_cast<int32_t>(-got) : NARWHAL_RESOURCE_BUNDLE_INVALID;
        }
        const DecodedBundle bundle = decode_bundle(bundle_bytes);
        ONX_Model private_model;
        read_model_from_bytes(private_model, archive_bytes, archive_len);
        const int write_version = apply_bundle_to_private_model(private_model, bundle);
        const Bytes out_bytes = write_model_to_bytes(private_model, write_version);
        *out_len = out_bytes.size();
        if (out_bytes.size() <= out_capacity && !out_bytes.empty()) {
            std::memcpy(out_archive, out_bytes.data(), out_bytes.size());
        }
        return NARWHAL_RESOURCE_BUNDLE_OK;
    } catch (const LimitError& exc) {
        write_error_msg(error_out, error_cap, exc.what());
        return NARWHAL_RESOURCE_BUNDLE_LIMIT;
    } catch (const UnsupportedError& exc) {
        write_error_msg(error_out, error_cap, exc.what());
        return NARWHAL_RESOURCE_BUNDLE_UNSUPPORTED;
    } catch (const AbsentError& exc) {
        write_error_msg(error_out, error_cap, exc.what());
        return NARWHAL_RESOURCE_BUNDLE_ABSENT;
    } catch (const std::bad_alloc&) {
        write_error_msg(error_out, error_cap, "out of memory");
        return NARWHAL_RESOURCE_BUNDLE_LIMIT;
    } catch (const std::exception& exc) {
        write_error_msg(error_out, error_cap, exc.what());
        return NARWHAL_RESOURCE_BUNDLE_INVALID;
    } catch (...) {
        write_error_msg(error_out, error_cap, "unexpected C++ exception");
        return NARWHAL_RESOURCE_BUNDLE_PANIC;
    }
}

extern "C" NARWHAL_SDK_EXPORT int32_t narwhal_resource_sdk_self_test_v1(void) {
    SelfTestScope scope;
    try {
        ensure_on_begin();
        const uint8_t literal_bytes[4] = {0, 1, 0, 255};
        const uint8_t other_bytes[3] = {1, 2, 3};
        const uint8_t replaced_bytes[5] = {0, 1, 0, 42, 255};
        const ON_UUID uuid_r = ON_UuidFromString("77777777-1111-2222-3333-444444444444");
        const ON_UUID uuid_r2 = ON_UuidFromString("77777777-1111-2222-3333-444444444445");
        const ON_UUID uuid_img = ON_UuidFromString("99999999-1111-2222-3333-444444444444");
        const ON_UUID uuid_m = ON_UuidFromString("88888888-1111-2222-3333-444444444444");

        ONX_Model source;
        {
            auto file = std::make_unique<ON_EmbeddedFile>();
            ON_Buffer buf;
            if (buf.Write(sizeof(literal_bytes), literal_bytes) != sizeof(literal_bytes)) return __LINE__;
            if (!buf.SeekFromStart(0) || !file->LoadFromBuffer(buf)) return __LINE__;
            file->SetFilename(L"/public/tex.png");
            if (!file->SetId(uuid_r) || !file->SetName(L"TexResource") || !file->SetIndex(0)) return __LINE__;
            if (source.AddModelComponentForExperts(file.get(), true, false, false).IsEmpty()) return __LINE__;
            file.release();
        }
        {
            auto file2 = std::make_unique<ON_EmbeddedFile>();
            ON_Buffer buf;
            if (buf.Write(sizeof(other_bytes), other_bytes) != sizeof(other_bytes)) return __LINE__;
            if (!buf.SeekFromStart(0) || !file2->LoadFromBuffer(buf)) return __LINE__;
            file2->SetFilename(L"textures/other.png");
            if (!file2->SetId(uuid_r2) || !file2->SetName(L"OtherResource") || !file2->SetIndex(1)) return __LINE__;
            if (source.AddModelComponentForExperts(file2.get(), true, false, false).IsEmpty()) return __LINE__;
            file2.release();
        }
        {
            auto image = std::make_unique<ON_EmbeddedBitmap>();
            image->Create(sizeof(literal_bytes));
            auto* bits = static_cast<uint8_t*>(const_cast<void*>(image->m_buffer));
            if (!bits) return __LINE__;
            std::memcpy(bits, literal_bytes, sizeof(literal_bytes));
            image->m_buffer_crc32 = ON_CRC32(0, sizeof(literal_bytes), bits);
            if (!image->SetId(uuid_img) || !image->SetName(L"TexBitmap") || !image->SetIndex(0)) return __LINE__;
            image->SetFileFullPath(L"/public/img.png", false);
            if (source.AddModelComponentForExperts(image.get(), true, false, false).IsEmpty()) return __LINE__;
            image.release();
        }
        {
            auto mat = std::make_unique<ON_Material>();
            if (!mat->SetId(uuid_m) || !mat->SetName(L"ImageBackedMat") || !mat->SetIndex(0)) return __LINE__;
            ON_Texture tex0;
            tex0.m_type = ON_Texture::TYPE::bitmap_texture;
            tex0.m_image_file_reference.SetFullPath(L"/public/tex.png", false);
            if (mat->AddTexture(tex0) < 0) return __LINE__;
            ON_Texture tex1;
            tex1.m_type = ON_Texture::TYPE::bitmap_texture;
            tex1.m_image_file_reference.SetRelativePath(L"textures/other.png");
            if (mat->AddTexture(tex1) < 0) return __LINE__;
            if (source.AddModelComponentForExperts(mat.get(), true, false, false).IsEmpty()) return __LINE__;
            mat.release();
        }

        const Bytes src_3dm = write_model_to_bytes(source, kWrite3dmVersion);
        char err[256]{};
        if (narwhal_resource_sdk_extract_3dm_v1(
                src_3dm.data(), src_3dm.size(), 0, &scope.tokens[0],
                reinterpret_cast<uint8_t*>(err), sizeof(err)) != NARWHAL_RESOURCE_BUNDLE_OK) {
            return __LINE__;
        }
        const uint64_t token = scope.tokens[0];
        if (token == 0) return __LINE__;

        // Insufficient capacity must leave output untouched.
        uint8_t sentinel[8] = {0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA};
        const int64_t need = narwhal_resource_bundle_read_v1(token, sentinel, sizeof(sentinel));
        if (need <= static_cast<int64_t>(sizeof(sentinel))) return __LINE__;
        for (uint8_t b : sentinel) {
            if (b != 0xAA) return __LINE__;
        }

        Bytes bundle_buf(static_cast<size_t>(need));
        if (narwhal_resource_bundle_read_v1(token, bundle_buf.data(), bundle_buf.size()) != need) return __LINE__;
        const DecodedBundle decoded = decode_bundle(bundle_buf);
        if (decoded.entries.size() != 3 || decoded.refs.size() != 2) return __LINE__;
        if (decoded.entries[0].payload != Bytes(literal_bytes, literal_bytes + 4)) return __LINE__;
        if (decoded.entries[1].payload != Bytes(other_bytes, other_bytes + 3)) return __LINE__;
        if (decoded.entries[2].payload != Bytes(literal_bytes, literal_bytes + 4)) return __LINE__;
        uint8_t expected_img[16]{};
        uuid_to_bytes(uuid_img, expected_img);
        if (std::memcmp(decoded.entries[2].id, expected_img, 16) != 0) return __LINE__;
        uint8_t expected_m[16]{};
        uuid_to_bytes(uuid_m, expected_m);
        if (std::memcmp(decoded.refs[0].owner_id, expected_m, 16) != 0) return __LINE__;
        if (std::string(decoded.refs[0].slot_name.begin(), decoded.refs[0].slot_name.end()) != "bitmap-texture:0") {
            return __LINE__;
        }
        if (std::string(decoded.refs[1].slot_name.begin(), decoded.refs[1].slot_name.end()) != "bitmap-texture:1") {
            return __LINE__;
        }

        // Private replacement of slot 0 only: preserves entry 1, image uuid_img, and material M slot 1.
        const char* rep_filename = "/public/tex_v2.png";
        narwhal_resource_entry_input_v1_t rep{};
        rep.abi_version = NARWHAL_RESOURCE_BUNDLE_ABI_VERSION;
        rep.record_size = sizeof(rep);
        rep.resource_kind = NARWHAL_RESOURCE_KIND_EMBEDDED_FILE;
        rep.flags = NARWHAL_RESOURCE_FLAG_NAME_IS_SET;
        rep.index = decoded.entries[0].index;
        rep.archive_family = NARWHAL_RESOURCE_ARCHIVE_LOADED;
        std::memcpy(rep.id, decoded.entries[0].id, 16);
        rep.compressed_length = 0;
        rep.component_name = decoded.entries[0].component_name.data();
        rep.component_name_len = decoded.entries[0].component_name.size();
        rep.filename = reinterpret_cast<const uint8_t*>(rep_filename);
        rep.filename_len = std::strlen(rep_filename);
        rep.payload = replaced_bytes;
        rep.payload_len = sizeof(replaced_bytes);

        narwhal_resource_bundle_replace_v1_t rep_req{};
        rep_req.abi_version = NARWHAL_RESOURCE_BUNDLE_ABI_VERSION;
        rep_req.record_size = sizeof(rep_req);
        rep_req.source_token = token;
        rep_req.replacements = &rep;
        rep_req.replacement_count = 1;
        rep_req.replacements_byte_len = sizeof(rep);

        if (narwhal_resource_bundle_replace_v1(&rep_req, &scope.tokens[1]) != NARWHAL_RESOURCE_BUNDLE_OK) {
            return __LINE__;
        }
        const uint64_t rep_token = scope.tokens[1];
        if (rep_token == 0 || rep_token == token) return __LINE__;

        size_t out_len = 0;
        if (narwhal_resource_sdk_replace_3dm_v1(
                src_3dm.data(), src_3dm.size(), rep_token, nullptr, 0, &out_len,
                reinterpret_cast<uint8_t*>(err), sizeof(err)) != NARWHAL_RESOURCE_BUNDLE_OK) {
            return __LINE__;
        }
        Bytes replaced_3dm(out_len);
        if (narwhal_resource_sdk_replace_3dm_v1(
                src_3dm.data(), src_3dm.size(), rep_token, replaced_3dm.data(), replaced_3dm.size(), &out_len,
                reinterpret_cast<uint8_t*>(err), sizeof(err)) != NARWHAL_RESOURCE_BUNDLE_OK) {
            return __LINE__;
        }

        // Independently reopen the produced .3dm archive:
        // - ON_EmbeddedFile preserves index/filename/payload (openNURBS .3dm read assigns fresh IDs);
        // - ON_EmbeddedBitmap preserves UUID uuid_img, name, path, and bytes;
        // - ON_Material preserves UUID uuid_m, updated slot 0, and untouched slot 1.
        ONX_Model reopened;
        read_model_from_bytes(reopened, replaced_3dm.data(), out_len);
        {
            ONX_ModelComponentIterator ef_it(reopened, ON_ModelComponent::Type::EmbeddedFile);
            const auto* ef0 = dynamic_cast<const ON_EmbeddedFile*>(ef_it.FirstComponentReference().ModelComponent());
            const auto* ef1 = dynamic_cast<const ON_EmbeddedFile*>(ef_it.NextComponentReference().ModelComponent());
            if (!ef0 || ef0->Index() != 0 || ef0->Filename() != ON_wString(L"/public/tex_v2.png")) return __LINE__;
            if (read_embedded_payload(*ef0, kMaxArchiveBytes) != Bytes(replaced_bytes, replaced_bytes + 5)) {
                return __LINE__;
            }
            if (!ef1 || ef1->Index() != 1 || ef1->Filename() != ON_wString(L"textures/other.png")) return __LINE__;
            if (read_embedded_payload(*ef1, kMaxArchiveBytes) != Bytes(other_bytes, other_bytes + 3)) {
                return __LINE__;
            }
        }
        {
            ONX_ModelComponentIterator img_it(reopened, ON_ModelComponent::Type::Image);
            const auto* img = dynamic_cast<const ON_EmbeddedBitmap*>(img_it.FirstComponentReference().ModelComponent());
            if (!img || img->Id() != uuid_img || img->m_sizeof_buffer != sizeof(literal_bytes)) return __LINE__;
            if (std::memcmp(img->m_buffer, literal_bytes, sizeof(literal_bytes)) != 0) return __LINE__;
        }
        {
            ONX_ModelComponentIterator mat_it(reopened, ON_ModelComponent::Type::RenderMaterial);
            const auto* mat = dynamic_cast<const ON_Material*>(mat_it.FirstComponentReference().ModelComponent());
            if (!mat || mat->Id() != uuid_m || mat->m_textures.Count() != 2) return __LINE__;
            if (mat->m_textures[0].m_image_file_reference.FullPath() != ON_wString(L"/public/tex_v2.png")) {
                return __LINE__;
            }
            if (mat->m_textures[1].m_image_file_reference.RelativePath() != ON_wString(L"textures/other.png")) {
                return __LINE__;
            }
        }

        // Isolated close-and-drain: BUSY while tokens remain, CLOSED for new acquisitions, OK after release.
        if (narwhal_resource_bundle_close_v1() != NARWHAL_RESOURCE_BUNDLE_BUSY) return __LINE__;
        uint64_t rejected = 999;
        if (narwhal_resource_sdk_extract_3dm_v1(
                src_3dm.data(), src_3dm.size(), 0, &rejected,
                reinterpret_cast<uint8_t*>(err), sizeof(err)) != NARWHAL_RESOURCE_BUNDLE_CLOSED) {
            return __LINE__;
        }
        if (rejected != 999) return __LINE__;
        if (narwhal_resource_bundle_release_v1(token) != NARWHAL_RESOURCE_BUNDLE_OK) return __LINE__;
        scope.tokens[0] = 0;
        if (narwhal_resource_bundle_release_v1(rep_token) != NARWHAL_RESOURCE_BUNDLE_OK) return __LINE__;
        scope.tokens[1] = 0;
        if (narwhal_resource_bundle_close_v1() != NARWHAL_RESOURCE_BUNDLE_OK) return __LINE__;
        if (narwhal_resource_bundle_open_v1() != NARWHAL_RESOURCE_BUNDLE_OK) return __LINE__;
        return 0;
    } catch (...) {
        return -1;
    }
}
