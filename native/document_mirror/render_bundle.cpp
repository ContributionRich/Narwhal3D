// SPDX-License-Identifier: GPL-3.0-or-later
// Historical render tables: SDK extract/replace C++ glue (#672, OURS policy).
//
// Reuses existing single-source openNURBS helpers from mirror.cpp without CPython
// initialization (`NARWHAL_DOCUMENT_MIRROR_NO_PYTHON`). Rust owns the C ABI,
// bounded manifest validation, generation-tagged tokens, cancellation, and
// close-and-drain lifecycle; all openNURBS SDK calls stay here.
//
// Linux x86_64 standalone native build/run against pinned openNURBS SDK:
//   g++ -std=c++17 -O2 -Wall -Wextra -Wno-unused-parameter -Wno-unused-function \
//       -DNARWHAL_RENDER_BUNDLE_MAIN -I"$TREE/src/lib/opennurbs" \
//       native/document_mirror/render_bundle.cpp "$POLICY" "${ARCHIVES[@]}" -lpthread -ldl -lm

#define NARWHAL_DOCUMENT_MIRROR_NO_PYTHON
#include "mirror.cpp"
#include "include/narwhal_render_bundle.h"

#include <mutex>

namespace {

constexpr size_t NRB_MAX_XML_NESTING = 512;

void ensure_opennurbs_begun() {
    static std::once_flag on_begin_once;
    std::call_once(on_begin_once, []() { ON::Begin(); });
}

bool is_xml_ws(char c) {
    return c == ' ' || c == '\t' || c == '\r' || c == '\n';
}

bool is_content_or_derived_tag(const std::string& tag, bool include_sections) {
    if (tag == "material" || tag == "environment" || tag == "texture") return true;
    if (!include_sections) return false;
    return tag == "materials" || tag == "environments" || tag == "textures"
        || tag == "render-content" || tag == "material-section"
        || tag == "environment-section" || tag == "texture-section"
        || tag == "render-content-section";
}

bool scan_xml_tags(const std::string& xml,
                   size_t max_content_depth,
                   size_t max_total_depth,
                   bool* saw_derived_tag) {
    size_t i = 0;
    size_t total_depth = 0;
    size_t content_depth = 0;
    if (saw_derived_tag) *saw_derived_tag = false;

    while (i < xml.size()) {
        if (xml[i] != '<') {
            ++i;
            continue;
        }
        if (i + 2 <= xml.size() && xml[i + 1] == '?') {
            const size_t end = xml.find("?>", i + 2);
            if (end == std::string::npos) break;
            i = end + 2;
            continue;
        }
        if (i + 4 <= xml.size() && xml.compare(i, 4, "<!--") == 0) {
            const size_t end = xml.find("-->", i + 4);
            if (end == std::string::npos) break;
            i = end + 3;
            continue;
        }
        if (i + 9 <= xml.size() && xml.compare(i, 9, "<![CDATA[") == 0) {
            const size_t end = xml.find("]]>", i + 9);
            if (end == std::string::npos) break;
            i = end + 3;
            continue;
        }
        if (i + 1 < xml.size() && xml[i + 1] == '!') {
            const size_t end = xml.find('>', i + 2);
            if (end == std::string::npos) break;
            i = end + 1;
            continue;
        }

        const bool is_close = (i + 1 < xml.size() && xml[i + 1] == '/');
        const size_t name_start = is_close ? i + 2 : i + 1;
        size_t p = name_start;
        while (p < xml.size() && !is_xml_ws(xml[p]) && xml[p] != '>' && xml[p] != '/') {
            ++p;
        }
        const std::string tag_name = xml.substr(name_start, p - name_start);

        char quote = '\0';
        char last_non_ws = '\0';
        size_t close_idx = std::string::npos;
        while (p < xml.size()) {
            const char c = xml[p];
            if (quote != '\0') {
                if (c == quote) quote = '\0';
            } else if (c == '"' || c == '\'') {
                quote = c;
                last_non_ws = c;
            } else if (c == '>') {
                close_idx = p;
                break;
            } else if (!is_xml_ws(c)) {
                last_non_ws = c;
            }
            ++p;
        }
        if (close_idx == std::string::npos) break;

        if (is_close) {
            if (total_depth > 0) --total_depth;
            if (is_content_or_derived_tag(tag_name, false) && content_depth > 0) --content_depth;
        } else if (!tag_name.empty()) {
            if (saw_derived_tag && is_content_or_derived_tag(tag_name, true)) {
                *saw_derived_tag = true;
            }
            ++total_depth;
            if (total_depth > max_total_depth) return false;
            if (is_content_or_derived_tag(tag_name, false)) {
                ++content_depth;
                if (content_depth > max_content_depth) return false;
            }
            if (last_non_ws == '/') {
                --total_depth;
                if (is_content_or_derived_tag(tag_name, false)) --content_depth;
            }
        }
        i = close_idx + 1;
    }
    return true;
}

bool xml_within_depth_bounds(const std::string& xml) {
    return scan_xml_tags(xml, NRB_MAX_TREE_DEPTH + 1u, NRB_MAX_XML_NESTING, nullptr);
}

bool has_derived_rdk_content_tag(const std::string& xml) {
    bool saw_derived = false;
    (void)scan_xml_tags(xml, SIZE_MAX, SIZE_MAX, &saw_derived);
    return saw_derived;
}

std::string text_of(const ON_wString& s) {
    const auto b = utf8(s);
    return std::string(b.begin(), b.end());
}

void put_u32(Bytes& out, uint32_t v) {
    const unsigned char d[] = {
        static_cast<unsigned char>(v),
        static_cast<unsigned char>(v >> 8),
        static_cast<unsigned char>(v >> 16),
        static_cast<unsigned char>(v >> 24),
    };
    append(out, d, sizeof d);
}

void put_i32(Bytes& out, int32_t v) {
    put_u32(out, static_cast<uint32_t>(v));
}

void put_u64(Bytes& out, uint64_t v) {
    const unsigned char d[] = {
        static_cast<unsigned char>(v),
        static_cast<unsigned char>(v >> 8),
        static_cast<unsigned char>(v >> 16),
        static_cast<unsigned char>(v >> 24),
        static_cast<unsigned char>(v >> 32),
        static_cast<unsigned char>(v >> 40),
        static_cast<unsigned char>(v >> 48),
        static_cast<unsigned char>(v >> 56),
    };
    append(out, d, sizeof d);
}

void patch_u64(Bytes& out, size_t at, uint64_t v) {
    for (size_t i = 0; i < 8; ++i) {
        out[at + i] = static_cast<unsigned char>(v >> (8 * i));
    }
}

bool read_u32(const uint8_t* p, size_t len, size_t at, uint32_t& out) {
    if (at > len || len - at < 4) return false;
    out = static_cast<uint32_t>(p[at])
        | (static_cast<uint32_t>(p[at + 1]) << 8)
        | (static_cast<uint32_t>(p[at + 2]) << 16)
        | (static_cast<uint32_t>(p[at + 3]) << 24);
    return true;
}

bool read_i32(const uint8_t* p, size_t len, size_t at, int32_t& out) {
    uint32_t u = 0;
    if (!read_u32(p, len, at, u)) return false;
    out = static_cast<int32_t>(u);
    return true;
}

bool read_u64(const uint8_t* p, size_t len, size_t at, uint64_t& out) {
    if (at > len || len - at < 8) return false;
    out = 0;
    for (size_t i = 0; i < 8; ++i) {
        out |= static_cast<uint64_t>(p[at + i]) << (8 * i);
    }
    return true;
}

void uuid_to_bytes16(const ON_UUID& id, uint8_t out[16]) {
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

ON_UUID bytes16_to_uuid(const uint8_t in[16]) {
    ON_UUID id{};
    id.Data1 = (static_cast<uint32_t>(in[0]) << 24)
             | (static_cast<uint32_t>(in[1]) << 16)
             | (static_cast<uint32_t>(in[2]) << 8)
             | static_cast<uint32_t>(in[3]);
    id.Data2 = static_cast<uint16_t>((static_cast<uint16_t>(in[4]) << 8) | in[5]);
    id.Data3 = static_cast<uint16_t>((static_cast<uint16_t>(in[6]) << 8) | in[7]);
    std::memcpy(id.Data4, in + 8, 8);
    return id;
}

struct ChildSpec {
    uint8_t id[16]{};
    uint32_t parent_node_index = UINT32_MAX;
    uint32_t depth = 1;
    bool name_is_set = false;
    std::string name;
};

struct ContentSpec {
    uint32_t kind = 0;
    int32_t component_index = -1;
    bool name_is_set = false;
    uint8_t id[16]{};
    std::string name;
    std::string xml;
    std::vector<ChildSpec> children;
};

struct ParsedManifest {
    std::vector<ContentSpec> contents;
    std::string rdk_xml;
};

int32_t collect_children(const ON_RenderContent& rc,
                         uint32_t parent_idx,
                         uint32_t depth,
                         std::vector<ChildSpec>& out) {
    auto it = rc.GetChildIterator();
    for (const ON_RenderContent* child = it.GetNextChild(); child; child = it.GetNextChild()) {
        if (depth > NRB_MAX_TREE_DEPTH) return NRB_LIMIT;
        if (out.size() >= NRB_MAX_CHILDREN_PER_CONTENT) return NRB_LIMIT;
        if (child->FirstUserData()) return NRB_USERDATA;
        ChildSpec spec;
        uuid_to_bytes16(child->Id(), spec.id);
        spec.parent_node_index = parent_idx;
        spec.depth = depth;
        spec.name_is_set = child->NameIsSet();
        if (spec.name_is_set) {
            const Bytes n = utf8(ON_wString(child->NameAsPointer()));
            spec.name.assign(reinterpret_cast<const char*>(n.data()), n.size());
        }
        const uint32_t this_idx = static_cast<uint32_t>(out.size());
        out.push_back(std::move(spec));
        const int32_t sub = collect_children(*child, this_idx, depth + 1, out);
        if (sub != NRB_OK) return sub;
    }
    return NRB_OK;
}

int32_t sdk_extract_impl(void*,
                         const uint8_t* archive_bytes,
                         size_t archive_len,
                         narwhal_render_bundle_emit_fn emit,
                         void* emit_ctx) {
    try {
        if (!archive_bytes || archive_len == 0 || !emit) return NRB_INVALID;
        ensure_opennurbs_begun();
        ON_Read3dmBufferArchive archive(archive_len, archive_bytes, false, 0, 0);
        ONX_Model model;
        ON_wString log_text;
        ON_TextLog log(log_text);
        if (!model.Read(archive, 0, 0, &log)) return NRB_CORRUPT;

        const auto list = components(model, ON_ModelComponent::Type::RenderContent);
        if (list.size() > NRB_MAX_CONTENTS) return NRB_LIMIT;

        Bytes out;
        // 48-byte NRB_RECORD_BUNDLE_HEADER, patched with totals after serialization.
        put_u32(out, NRB_ABI_VERSION);
        put_u32(out, 48u);
        put_u32(out, NRB_RECORD_BUNDLE_HEADER);
        put_u32(out, 0u);
        put_u64(out, 0u);
        put_u64(out, static_cast<uint64_t>(list.size()));
        put_u64(out, 0u);
        put_u64(out, 0u);

        uint64_t total_children = 0;
        for (const auto* comp : list) {
            const auto* rc_ptr = dynamic_cast<const ON_RenderContent*>(comp);
            if (!rc_ptr) return NRB_INVALID;
            const ON_RenderContent& rc = *rc_ptr;
            if (rc.FirstUserData()) return NRB_USERDATA;
            const uint32_t kind = dynamic_cast<const ON_RenderMaterial*>(&rc) ? NRB_CONTENT_MATERIAL
                                : dynamic_cast<const ON_RenderEnvironment*>(&rc) ? NRB_CONTENT_ENVIRONMENT
                                : dynamic_cast<const ON_RenderTexture*>(&rc) ? NRB_CONTENT_TEXTURE
                                : 0u;
            if (kind == 0u) return NRB_INVALID;

            std::vector<ChildSpec> children;
            const int32_t child_rc = collect_children(rc, UINT32_MAX, 1u, children);
            if (child_rc != NRB_OK) return child_rc;

            const Bytes name = rc.NameIsSet() ? utf8(ON_wString(rc.NameAsPointer())) : Bytes();
            const Bytes xml = utf8(rc.XML(true));
            if (name.size() > NRB_MAX_NAME_BYTES || xml.size() > NRB_MAX_XML_BYTES) return NRB_LIMIT;

            uint8_t id16[16]{};
            uuid_to_bytes16(rc.Id(), id16);
            const uint64_t rec_size64 = 56ull + name.size() + xml.size();
            if (rec_size64 > std::numeric_limits<uint32_t>::max()) return NRB_LIMIT;

            const int raw_index = rc.Index();
            const int32_t wire_index = (raw_index == ON_UNSET_INT_INDEX) ? -1 : static_cast<int32_t>(raw_index);
            put_u32(out, NRB_ABI_VERSION);
            put_u32(out, static_cast<uint32_t>(rec_size64));
            put_u32(out, NRB_RECORD_CONTENT);
            put_u32(out, kind);
            put_i32(out, wire_index);
            put_u32(out, rc.NameIsSet() ? NRB_FLAG_NAME_IS_SET : 0u);
            append(out, id16, sizeof id16);
            put_u32(out, static_cast<uint32_t>(children.size()));
            put_u32(out, static_cast<uint32_t>(name.size()));
            put_u64(out, static_cast<uint64_t>(xml.size()));
            append(out, name.data(), name.size());
            append(out, xml.data(), xml.size());

            for (const auto& ch : children) {
                if (ch.name.size() > NRB_MAX_NAME_BYTES) return NRB_LIMIT;
                const uint64_t c_size64 = 48ull + ch.name.size();
                if (c_size64 > std::numeric_limits<uint32_t>::max()) return NRB_LIMIT;
                put_u32(out, NRB_ABI_VERSION);
                put_u32(out, static_cast<uint32_t>(c_size64));
                put_u32(out, NRB_RECORD_CHILD_NODE);
                put_u32(out, ch.name_is_set ? NRB_FLAG_NAME_IS_SET : 0u);
                append(out, ch.id, sizeof ch.id);
                put_u32(out, ch.parent_node_index);
                put_u32(out, ch.depth);
                put_u64(out, static_cast<uint64_t>(ch.name.size()));
                append(out, ch.name.data(), ch.name.size());
            }
            total_children += children.size();
        }

        const Bytes rdk_xml = rdk_document_xml(model);
        if (rdk_xml.size() > NRB_MAX_XML_BYTES) return NRB_LIMIT;
        const uint64_t rdk_size64 = 24ull + rdk_xml.size();
        if (rdk_size64 > std::numeric_limits<uint32_t>::max()) return NRB_LIMIT;
        put_u32(out, NRB_ABI_VERSION);
        put_u32(out, static_cast<uint32_t>(rdk_size64));
        put_u32(out, NRB_RECORD_RDK_XML);
        put_u32(out, 0u);
        put_u64(out, static_cast<uint64_t>(rdk_xml.size()));
        append(out, rdk_xml.data(), rdk_xml.size());

        patch_u64(out, 32, total_children);
        patch_u64(out, 40, static_cast<uint64_t>(rdk_xml.size()));
        return emit(emit_ctx, out.data(), out.size());
    } catch (const std::bad_alloc&) {
        return NRB_LIMIT;
    } catch (const std::exception&) {
        return NRB_CORRUPT;
    } catch (...) {
        return NRB_PANIC;
    }
}

bool parse_manifest_bytes(const uint8_t* data, size_t len, ParsedManifest& out) {
    uint32_t abi = 0, rec_size = 0, rec_kind = 0, header_flags = 0;
    uint64_t content_count = 0, total_children = 0, rdk_len = 0;
    if (!read_u32(data, len, 0, abi) || !read_u32(data, len, 4, rec_size)
        || !read_u32(data, len, 8, rec_kind) || !read_u32(data, len, 12, header_flags)
        || !read_u64(data, len, 24, content_count) || !read_u64(data, len, 32, total_children)
        || !read_u64(data, len, 40, rdk_len)) {
        return false;
    }
    if (abi != NRB_ABI_VERSION || rec_size != 48u || rec_kind != NRB_RECORD_BUNDLE_HEADER
        || header_flags != 0u) {
        return false;
    }
    if (content_count > NRB_MAX_CONTENTS || rdk_len > NRB_MAX_XML_BYTES) return false;

    size_t at = 48;
    uint64_t seen_children = 0;
    out.contents.reserve(static_cast<size_t>(content_count));
    for (uint64_t i = 0; i < content_count; ++i) {
        uint32_t c_abi = 0, c_size = 0, c_kind = 0, kind = 0, flags = 0, child_count = 0, name_len = 0;
        int32_t comp_index = -1;
        uint64_t xml_len = 0;
        if (!read_u32(data, len, at, c_abi) || !read_u32(data, len, at + 4, c_size)
            || !read_u32(data, len, at + 8, c_kind) || !read_u32(data, len, at + 12, kind)
            || !read_i32(data, len, at + 16, comp_index) || !read_u32(data, len, at + 20, flags)
            || !read_u32(data, len, at + 40, child_count) || !read_u32(data, len, at + 44, name_len)
            || !read_u64(data, len, at + 48, xml_len)) {
            return false;
        }
        if (c_abi != NRB_ABI_VERSION || c_kind != NRB_RECORD_CONTENT) return false;
        if (at + 56 > len) return false;
        if (name_len > NRB_MAX_NAME_BYTES || xml_len > NRB_MAX_XML_BYTES || child_count > NRB_MAX_CHILDREN_PER_CONTENT) {
            return false;
        }
        if (len - (at + 56) < static_cast<size_t>(name_len) + static_cast<size_t>(xml_len)) return false;

        ContentSpec c;
        c.kind = kind;
        c.component_index = comp_index;
        c.name_is_set = (flags & NRB_FLAG_NAME_IS_SET) != 0;
        std::memcpy(c.id, data + at + 24, 16);
        c.name.assign(reinterpret_cast<const char*>(data + at + 56), name_len);
        c.xml.assign(reinterpret_cast<const char*>(data + at + 56 + name_len), static_cast<size_t>(xml_len));
        if (c.name.find('\0') != std::string::npos || c.xml.find('\0') != std::string::npos) return false;
        at += 56 + static_cast<size_t>(name_len) + static_cast<size_t>(xml_len);

        c.children.reserve(child_count);
        for (uint32_t k = 0; k < child_count; ++k) {
            uint32_t n_abi = 0, n_size = 0, n_kind = 0, n_flags = 0, p_idx = 0, depth = 0;
            uint64_t ch_name_len = 0;
            if (!read_u32(data, len, at, n_abi) || !read_u32(data, len, at + 4, n_size)
                || !read_u32(data, len, at + 8, n_kind) || !read_u32(data, len, at + 12, n_flags)
                || !read_u32(data, len, at + 32, p_idx) || !read_u32(data, len, at + 36, depth)
                || !read_u64(data, len, at + 40, ch_name_len)) {
                return false;
            }
            if (n_abi != NRB_ABI_VERSION || n_kind != NRB_RECORD_CHILD_NODE) return false;
            if (at + 48 > len || ch_name_len > NRB_MAX_NAME_BYTES) return false;
            if (len - (at + 48) < static_cast<size_t>(ch_name_len)) return false;
            ChildSpec ch;
            ch.name_is_set = (n_flags & NRB_FLAG_NAME_IS_SET) != 0;
            std::memcpy(ch.id, data + at + 16, 16);
            ch.parent_node_index = p_idx;
            ch.depth = depth;
            ch.name.assign(reinterpret_cast<const char*>(data + at + 48), static_cast<size_t>(ch_name_len));
            if (ch.name.find('\0') != std::string::npos) return false;
            at += 48 + static_cast<size_t>(ch_name_len);
            c.children.push_back(std::move(ch));
            ++seen_children;
        }
        out.contents.push_back(std::move(c));
    }
    if (seen_children != total_children) return false;

    uint32_t r_abi = 0, r_size = 0, r_kind = 0, r_res = 0;
    uint64_t r_len = 0;
    if (!read_u32(data, len, at, r_abi) || !read_u32(data, len, at + 4, r_size)
        || !read_u32(data, len, at + 8, r_kind) || !read_u32(data, len, at + 12, r_res)
        || !read_u64(data, len, at + 16, r_len)) {
        return false;
    }
    if (r_abi != NRB_ABI_VERSION || r_kind != NRB_RECORD_RDK_XML || r_len != rdk_len) return false;
    if (at + 24 > len || len - (at + 24) != static_cast<size_t>(r_len)) return false;
    out.rdk_xml.assign(reinterpret_cast<const char*>(data + at + 24), static_cast<size_t>(r_len));
    if (out.rdk_xml.find('\0') != std::string::npos) return false;
    return true;
}

bool xml_root_tag_matches(uint32_t kind, const std::string& xml) {
    const char* want = kind == NRB_CONTENT_MATERIAL ? "material"
                     : kind == NRB_CONTENT_ENVIRONMENT ? "environment"
                     : kind == NRB_CONTENT_TEXTURE ? "texture"
                     : nullptr;
    if (!want) return false;
    size_t pos = 0;
    while (pos < xml.size()) {
        while (pos < xml.size() && (xml[pos] == ' ' || xml[pos] == '\t' || xml[pos] == '\r' || xml[pos] == '\n')) {
            ++pos;
        }
        if (pos + 2 <= xml.size() && xml[pos] == '<' && xml[pos + 1] == '?') {
            const size_t end = xml.find("?>", pos + 2);
            if (end == std::string::npos) return false;
            pos = end + 2;
            continue;
        }
        if (pos + 4 <= xml.size() && xml.compare(pos, 4, "<!--") == 0) {
            const size_t end = xml.find("-->", pos + 4);
            if (end == std::string::npos) return false;
            pos = end + 3;
            continue;
        }
        break;
    }
    if (pos >= xml.size() || xml[pos] != '<') return false;
    ++pos;
    const size_t start = pos;
    while (pos < xml.size() && xml[pos] != ' ' && xml[pos] != '\t' && xml[pos] != '\r'
           && xml[pos] != '\n' && xml[pos] != '>' && xml[pos] != '/') {
        ++pos;
    }
    return xml.compare(start, pos - start, want) == 0;
}

bool apply_child_identities(ON_RenderContent& rc,
                            const std::vector<ChildSpec>& specs,
                            size_t& cursor,
                            uint32_t expected_parent,
                            uint32_t depth) {
    auto it = rc.GetChildIterator();
    for (ON_RenderContent* child = it.GetNextChild(); child; child = it.GetNextChild()) {
        if (cursor >= specs.size()) return false;
        const auto& spec = specs[cursor];
        if (spec.parent_node_index != expected_parent || spec.depth != depth) return false;
        if (!child->SetId(bytes16_to_uuid(spec.id))) return false;
        if (spec.name_is_set) {
            const ON_wString wname(spec.name.c_str());
            if (!child->SetName(static_cast<const wchar_t*>(wname))) return false;
        } else {
            if (!child->ClearName()) return false;
        }
        const uint32_t this_idx = static_cast<uint32_t>(cursor);
        ++cursor;
        if (!apply_child_identities(*child, specs, cursor, this_idx, depth + 1)) return false;
    }
    return true;
}

std::unique_ptr<ON_RenderContent> make_render_content_kind(uint32_t kind) {
    switch (kind) {
        case NRB_CONTENT_MATERIAL: return std::make_unique<ON_RenderMaterial>();
        case NRB_CONTENT_ENVIRONMENT: return std::make_unique<ON_RenderEnvironment>();
        case NRB_CONTENT_TEXTURE: return std::make_unique<ON_RenderTexture>();
        default: return nullptr;
    }
}

int32_t sdk_replace_impl(void*,
                         const uint8_t* bundle_bytes,
                         size_t bundle_len,
                         const uint8_t* target_archive,
                         size_t target_len,
                         narwhal_render_bundle_emit_fn emit,
                         void* emit_ctx) {
    try {
        if (!bundle_bytes || !target_archive || target_len == 0 || !emit) return NRB_INVALID;
        ensure_opennurbs_begun();

        ParsedManifest manifest;
        if (!parse_manifest_bytes(bundle_bytes, bundle_len, manifest)) return NRB_INVALID;

        ON_Read3dmBufferArchive in(target_len, target_archive, false, 0, 0);
        ONX_Model source;
        ON_wString read_log_text;
        ON_TextLog read_log(read_log_text);
        if (!source.Read(in, 0, 0, &read_log)) return NRB_CORRUPT;

        auto replaced = std::make_unique<ONX_Model>();
        replaced->m_sStartSectionComments = source.m_sStartSectionComments;
        replaced->m_settings = source.m_settings;
        restore_settings(source.m_settings, replaced->m_settings);
        replaced->m_properties = source.m_properties;
        {
            ON_ClassArray<ON_UserString> strings;
            source.GetDocumentUserStrings(strings);
            for (int i = 0; i < strings.Count(); ++i) {
                const ON_wString key(static_cast<const wchar_t*>(strings[i].m_key));
                const ON_wString val(static_cast<const wchar_t*>(strings[i].m_string_value));
                if (!replaced->SetDocumentUserString(key, val)) return NRB_CORRUPT;
            }
        }
        for (const auto* live_layer : layers(source)) {
            auto layer = materialize<ON_Layer>(*live_layer, nullptr, true);
            if (live_layer->Index() < 0) return NRB_CORRUPT;
            reserve_index_gaps(*replaced, ON_ModelComponent::Type::Layer,
                               static_cast<unsigned>(live_layer->Index()), "layer");
            if (!layer->SetIndex(live_layer->Index())) return NRB_CORRUPT;
            auto ref = replaced->AddModelComponentForExperts(layer.get(), true, false, false);
            if (ref.IsEmpty()) return NRB_CORRUPT;
            layer.release();
        }
        for (const auto* live_style : dimstyles(source)) {
            auto style = materialize<ON_DimStyle>(*live_style, nullptr, true);
            if (live_style->Index() < 0) return NRB_CORRUPT;
            reserve_index_gaps(*replaced, ON_ModelComponent::Type::DimStyle,
                               static_cast<unsigned>(live_style->Index()), "dimension style");
            auto ref = replaced->AddManagedModelComponent(style.get(), false);
            if (ref.IsEmpty()) return NRB_CORRUPT;
            style.release();
        }
        for (const auto& table : kComponentTables) {
            if (table.type == ON_ModelComponent::Type::RenderContent) continue;
            for (const auto* live_component : components(source, table.type)) {
                auto component = copy_component(table, *live_component);
                if (live_component->Index() == ON_UNSET_INT_INDEX) {
                    auto ref = replaced->AddModelComponentForExperts(component.get(), true, false, false);
                    if (ref.IsEmpty()) return NRB_CORRUPT;
                    component.release();
                    continue;
                }
                if (live_component->Index() < 0) return NRB_CORRUPT;
                reserve_index_gaps(*replaced, table.type,
                                   static_cast<unsigned>(live_component->Index()), table.name);
                if (!component->SetIndex(live_component->Index())) return NRB_CORRUPT;
                auto ref = replaced->AddModelComponentForExperts(component.get(), true, false, false);
                if (ref.IsEmpty()) return NRB_CORRUPT;
                component.release();
            }
        }
        for (int i = 0; i < source.m_userdata_table.Count(); ++i) {
            if (!source.m_userdata_table[i]) return NRB_CORRUPT;
            replaced->m_userdata_table.Append(new ONX_Model_UserData(*source.m_userdata_table[i]));
        }
        for (const auto& row : rows(source)) {
            append_object(*replaced, row, &source);
        }

        // Insert exact render content trees, reusing single-source copy_render_content/copy_identity.
        for (const auto& c : manifest.contents) {
            if (!xml_within_depth_bounds(c.xml)) return NRB_LIMIT;
            if (!xml_root_tag_matches(c.kind, c.xml)) return NRB_INVALID;
            auto tmp = make_render_content_kind(c.kind);
            auto src_rc = make_render_content_kind(c.kind);
            if (!tmp || !src_rc) return NRB_INVALID;
            const ON_wString wxml(c.xml.c_str());
            if (!tmp->SetXML(static_cast<const wchar_t*>(wxml))) return NRB_CORRUPT;
            if (!src_rc->SetXML(tmp->XML(true))) return NRB_CORRUPT;
            if (!src_rc->SetId(bytes16_to_uuid(c.id))) return NRB_INVALID;
            if (c.name_is_set) {
                const ON_wString wname(c.name.c_str());
                if (!src_rc->SetName(static_cast<const wchar_t*>(wname))) return NRB_INVALID;
            } else {
                if (!src_rc->ClearName()) return NRB_INVALID;
            }
            size_t cursor = 0;
            if (!apply_child_identities(*src_rc, c.children, cursor, UINT32_MAX, 1u)
                || cursor != c.children.size()) {
                return NRB_CORRUPT;
            }
            auto copied = copy_render_content(*src_rc);
            // RenderContent is not manifest-indexed in openNURBS (component_index is carried
            // as wire metadata; do not call reserve_index_gaps on RenderContent).
            auto ref = replaced->AddModelComponentForExperts(copied.get(), true, false, false);
            if (ref.IsEmpty()) return NRB_CORRUPT;
            copied.release();
            if (const auto* added = ON_RenderContent::Cast(ref.ModelComponent())) {
                SetModel(*added, *replaced);
            }
        }

        // Replace document RDK XML while preserving attribute order via double ReadFromStream.
        std::string want_rdk;
        if (!manifest.rdk_xml.empty()) {
            if (!xml_within_depth_bounds(manifest.rdk_xml)) return NRB_LIMIT;
            const ON_wString wxml(manifest.rdk_xml.c_str());
            ON_3dmRenderSettings reversed;
            if (ON_XMLNode::ReadError
                == ON_GetRdkDocNode(reversed).ReadFromStream(static_cast<const wchar_t*>(wxml), false, true)) {
                return NRB_CORRUPT;
            }
            const ON_wString text = ON_GetRdkDocNode(reversed).String();
            want_rdk = text_of(text);
            if (ON_XMLNode::ReadError
                == ON_GetRdkDocNode(replaced->m_settings.m_RenderSettings)
                       .ReadFromStream(static_cast<const wchar_t*>(text), false, true)) {
                return NRB_CORRUPT;
            }
        } else {
            ON_3dmRenderSettings clean_rs;
            ON_GetRdkDocNode(replaced->m_settings.m_RenderSettings) = ON_GetRdkDocNode(clean_rs);
        }

        ON_Write3dmBufferArchive out(0, max_stream, archive_3dm_version, ON::Version());
        ON_wString write_log_text;
        ON_TextLog write_log(write_log_text);
        if (!replaced->Write(out, 8, &write_log)) return NRB_CORRUPT;

        // Verify the produced archive preserves content XML, tree identities, and derived RDK
        // sections without silent writer rewriting or conflicting document XML.
        ONX_Model verify;
        {
            ON_Read3dmBufferArchive verify_arch(out.SizeOfArchive(), out.Buffer(), false, 0, 0);
            ON_wString verify_log_text;
            ON_TextLog verify_log(verify_log_text);
            if (!verify.Read(verify_arch, 0, 0, &verify_log)) return NRB_CORRUPT;
        }
        const auto verify_rc_list = components(verify, ON_ModelComponent::Type::RenderContent);
        if (verify_rc_list.size() != manifest.contents.size()) return NRB_INVALID;
        for (size_t i = 0; i < manifest.contents.size(); ++i) {
            const auto& want_c = manifest.contents[i];
            const auto* got_rc = ON_RenderContent::Cast(verify_rc_list[i]);
            if (!got_rc) return NRB_INVALID;
            uint8_t got_id[16]{};
            uuid_to_bytes16(got_rc->Id(), got_id);
            if (std::memcmp(got_id, want_c.id, 16) != 0) return NRB_INVALID;
            if (got_rc->NameIsSet() != want_c.name_is_set) return NRB_INVALID;
            if (want_c.name_is_set) {
                const Bytes gn = utf8(ON_wString(got_rc->NameAsPointer()));
                const std::string gname(reinterpret_cast<const char*>(gn.data()), gn.size());
                if (gname != want_c.name) return NRB_INVALID;
            }
            const Bytes gx = utf8(got_rc->XML(true));
            const std::string gxml(reinterpret_cast<const char*>(gx.data()), gx.size());
            if (gxml != want_c.xml) return NRB_INVALID;
            std::vector<ChildSpec> got_children;
            const int32_t cr = collect_children(*got_rc, UINT32_MAX, 1u, got_children);
            if (cr != NRB_OK || got_children.size() != want_c.children.size()) return NRB_INVALID;
            for (size_t k = 0; k < want_c.children.size(); ++k) {
                const auto& wc = want_c.children[k];
                const auto& gc = got_children[k];
                if (std::memcmp(gc.id, wc.id, 16) != 0
                    || gc.parent_node_index != wc.parent_node_index
                    || gc.depth != wc.depth
                    || gc.name_is_set != wc.name_is_set
                    || gc.name != wc.name) {
                    return NRB_INVALID;
                }
            }
        }
        if (!manifest.rdk_xml.empty()) {
            const Bytes got_rdk_bytes = rdk_document_xml(verify);
            const std::string got_rdk(reinterpret_cast<const char*>(got_rdk_bytes.data()),
                                      got_rdk_bytes.size());
            if (got_rdk != want_rdk && has_derived_rdk_content_tag(want_rdk)) {
                return NRB_INVALID;
            }
        }
        return emit(emit_ctx, static_cast<const uint8_t*>(out.Buffer()), out.SizeOfArchive());
    } catch (const std::bad_alloc&) {
        return NRB_LIMIT;
    } catch (const std::exception&) {
        return NRB_CORRUPT;
    } catch (...) {
        return NRB_PANIC;
    }
}

Bytes write_model_buffer(ONX_Model& model) {
    ON_Write3dmBufferArchive out(0, max_stream, archive_3dm_version, ON::Version());
    ON_wString log_text;
    ON_TextLog log(log_text);
    if (!model.Write(out, 8, &log)) {
        throw std::runtime_error("render bundle fixture write failed");
    }
    const auto* data = static_cast<const unsigned char*>(out.Buffer());
    return Bytes(data, data + out.SizeOfArchive());
}

Bytes build_direct_manifest_cpp(const std::string& p_xml,
                                const std::string& rdk_xml,
                                bool include_parent) {
    Bytes out;
    const uint8_t p_id[16] = {0x70, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1};
    const uint8_t c_id[16] = {0x70, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2};
    const std::string p_name = "Parent";
    const std::string c_name = "Child";

    put_u32(out, NRB_ABI_VERSION);
    put_u32(out, 48u);
    put_u32(out, NRB_RECORD_BUNDLE_HEADER);
    put_u32(out, 0u);
    put_u64(out, 0u);
    put_u64(out, include_parent ? 1ull : 0ull);
    put_u64(out, include_parent ? 1ull : 0ull);
    put_u64(out, static_cast<uint64_t>(rdk_xml.size()));

    if (include_parent) {
        put_u32(out, NRB_ABI_VERSION);
        put_u32(out, static_cast<uint32_t>(56 + p_name.size() + p_xml.size()));
        put_u32(out, NRB_RECORD_CONTENT);
        put_u32(out, NRB_CONTENT_MATERIAL);
        put_i32(out, 0);
        put_u32(out, NRB_FLAG_NAME_IS_SET);
        append(out, p_id, sizeof p_id);
        put_u32(out, 1u);
        put_u32(out, static_cast<uint32_t>(p_name.size()));
        put_u64(out, static_cast<uint64_t>(p_xml.size()));
        append(out, p_name.data(), p_name.size());
        append(out, p_xml.data(), p_xml.size());

        put_u32(out, NRB_ABI_VERSION);
        put_u32(out, static_cast<uint32_t>(48 + c_name.size()));
        put_u32(out, NRB_RECORD_CHILD_NODE);
        put_u32(out, NRB_FLAG_NAME_IS_SET);
        append(out, c_id, sizeof c_id);
        put_u32(out, UINT32_MAX);
        put_u32(out, 1u);
        put_u64(out, static_cast<uint64_t>(c_name.size()));
        append(out, c_name.data(), c_name.size());
    }

    put_u32(out, NRB_ABI_VERSION);
    put_u32(out, static_cast<uint32_t>(24 + rdk_xml.size()));
    put_u32(out, NRB_RECORD_RDK_XML);
    put_u32(out, 0u);
    put_u64(out, static_cast<uint64_t>(rdk_xml.size()));
    append(out, rdk_xml.data(), rdk_xml.size());
    return out;
}

}  // namespace

extern "C" {

#if defined(__GNUC__) && !defined(_WIN32)
#define NRB_SDK_EXPORT __attribute__((visibility("default")))
#else
#define NRB_SDK_EXPORT
#endif

NRB_SDK_EXPORT int32_t narwhal_render_bundle_sdk_init_v1(void) {
    ensure_opennurbs_begun();
    narwhal_render_bundle_sdk_ops_v1_t ops{};
    ops.abi_version = NRB_ABI_VERSION;
    ops.record_size = static_cast<uint32_t>(sizeof ops);
    ops.extract = &sdk_extract_impl;
    ops.replace = &sdk_replace_impl;
    ops.sdk_ctx = nullptr;
    return narwhal_render_bundle_register_sdk_v1(&ops);
}

// Native C/C++ caller acceptance fixture executed against real openNURBS SDK:
// Parent P / child C names Parent / Child, slot text 0.25, ground-plane altitude 11.
// Reopens produced archive independently and checks all literals, IDs, and source invariance.
int32_t nrb_test_sdk_literal_roundtrip(void) {
    try {
        ensure_opennurbs_begun();
        if (narwhal_render_bundle_abi() != NRB_ABI_VERSION) return __LINE__;
        if (narwhal_render_bundle_open_v1() != NRB_OK) return __LINE__;
        if (narwhal_render_bundle_sdk_init_v1() != NRB_OK) return __LINE__;

        const ON_UUID parent_id = ON_UuidFromString("70000000-0000-0000-0000-000000000001");
        const ON_UUID child_id = ON_UuidFromString("70000000-0000-0000-0000-000000000002");
        const ON_UUID target_obj_id = ON_UuidFromString("70000000-0000-0000-0000-000000000010");

        ONX_Model source;
        {
            auto material = std::make_unique<ON_RenderMaterial>();
            if (!material->SetXML(
                    L"<material instance-name=\"StaleParent\" instance-id=\"70000000-0000-0000-0000-000000000098\">"
                    L"<texture instance-name=\"StaleChild\" instance-id=\"70000000-0000-0000-0000-000000000099\" "
                    L"child-slot-name=\"text\"><parameters>"
                    L"<parameter name=\"text-double-amount\" type=\"double\">0.25</parameter>"
                    L"</parameters></texture></material>")) {
                return __LINE__;
            }
            if (!material->SetId(parent_id)) return __LINE__;
            if (!material->SetName(L"Parent")) return __LINE__;
            auto* child = material->FindChild(L"text");
            if (!child || !child->SetId(child_id) || !child->SetName(L"Child")) return __LINE__;
            if (source.AddModelComponentForExperts(material.get(), true, false, false).IsEmpty()) return __LINE__;
            material.release();
        }
        if (ON_XMLNode::ReadError
            == ON_GetRdkDocNode(source.m_settings.m_RenderSettings)
                   .ReadFromStream(
                       L"<rdk-doc><ground-plane><enabled type=\"bool\">true</enabled>"
                       L"<altitude type=\"double\">11</altitude></ground-plane></rdk-doc>",
                       false, true)) {
            return __LINE__;
        }
        const Bytes source_archive = write_model_buffer(source);

        ONX_Model reopened_src;
        {
            ON_Read3dmBufferArchive arch(source_archive.size(), source_archive.data(), false, 0, 0);
            if (!reopened_src.Read(arch)) return __LINE__;
        }
        const Bytes source_records_before = records(reopened_src);

        ONX_Model target;
        target.m_sStartSectionComments = "TargetStartSection";
        {
            auto layer = std::make_unique<ON_Layer>();
            layer->SetId(ON_UuidFromString("70000000-0000-0000-0000-000000000005"));
            layer->SetName(L"TargetLayer");
            layer->SetIndex(0);
            if (target.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
            layer.release();
            auto* line = new ON_LineCurve(ON_3dPoint(0, 0, 0), ON_3dPoint(3, 4, 0));
            auto* attrs = new ON_3dmObjectAttributes();
            attrs->m_uuid = target_obj_id;
            attrs->m_name = L"TargetLine";
            attrs->m_layer_index = 0;
            if (target.AddManagedModelGeometryComponent(line, attrs).IsEmpty()) return __LINE__;
        }
        const Bytes target_archive = write_model_buffer(target);
        const Bytes source_archive_before = source_archive;
        const Bytes target_archive_before = target_archive;

        narwhal_render_bundle_extract_request_v1_t ext{};
        ext.abi_version = NRB_ABI_VERSION;
        ext.record_size = static_cast<uint32_t>(sizeof ext);
        ext.flags = NRB_EXTRACT_ARCHIVE;
        ext.input_bytes = source_archive.data();
        ext.input_len = source_archive.size();
        uint64_t bundle_token = 0;
        if (narwhal_render_bundle_extract_v1(&ext, &bundle_token) != NRB_OK || bundle_token == 0) {
            return __LINE__;
        }

        const int64_t needed = narwhal_render_bundle_read_v1(bundle_token, nullptr, 0);
        if (needed <= 48) return __LINE__;
        std::vector<uint8_t> short_buf(static_cast<size_t>(needed) - 1, 0xA5);
        if (narwhal_render_bundle_read_v1(bundle_token, short_buf.data(), short_buf.size()) != needed) {
            return __LINE__;
        }
        for (uint8_t b : short_buf) {
            if (b != 0xA5) return __LINE__;
        }

        narwhal_render_bundle_replace_request_v1_t rep{};
        rep.abi_version = NRB_ABI_VERSION;
        rep.record_size = static_cast<uint32_t>(sizeof rep);
        rep.bundle_token = bundle_token;
        rep.target_archive = target_archive.data();
        rep.target_archive_len = target_archive.size();
        uint64_t result_token = 0;
        if (narwhal_render_bundle_replace_v1(&rep, &result_token) != NRB_OK || result_token == 0) {
            return __LINE__;
        }

        const int64_t rep_needed = narwhal_render_bundle_read_v1(result_token, nullptr, 0);
        if (rep_needed <= 48) return __LINE__;
        std::vector<uint8_t> rep_bytes(static_cast<size_t>(rep_needed));
        if (narwhal_render_bundle_read_v1(result_token, rep_bytes.data(), rep_bytes.size()) != rep_needed) {
            return __LINE__;
        }

        // Locate NRB_RECORD_ARCHIVE (kind = 5) in rep_bytes.
        uint64_t content_count = 0, total_children = 0;
        if (!read_u64(rep_bytes.data(), rep_bytes.size(), 24, content_count)
            || !read_u64(rep_bytes.data(), rep_bytes.size(), 32, total_children)) {
            return __LINE__;
        }
        size_t at = 48;
        for (uint64_t i = 0; i < content_count + total_children + 1; ++i) {
            uint32_t sz = 0;
            if (!read_u32(rep_bytes.data(), rep_bytes.size(), at + 4, sz)) return __LINE__;
            at += sz;
        }
        uint32_t arch_kind = 0;
        uint64_t arch_len = 0;
        if (!read_u32(rep_bytes.data(), rep_bytes.size(), at + 8, arch_kind)
            || arch_kind != NRB_RECORD_ARCHIVE
            || !read_u64(rep_bytes.data(), rep_bytes.size(), at + 16, arch_len)
            || at + 56 + arch_len != rep_bytes.size()) {
            return __LINE__;
        }
        const uint8_t* produced_ptr = rep_bytes.data() + at + 56;

        // Independently reopen the produced archive with ONX_Model::Read.
        ONX_Model reopened;
        {
            ON_Read3dmBufferArchive arch(static_cast<size_t>(arch_len), produced_ptr, false, 0, 0);
            if (!reopened.Read(arch)) return __LINE__;
        }
        const auto rc_list = components(reopened, ON_ModelComponent::Type::RenderContent);
        if (rc_list.size() != 1) return __LINE__;
        const auto* mat = ON_RenderMaterial::Cast(rc_list[0]);
        if (!mat || mat->Id() != parent_id || text_of(mat->Name()) != "Parent") return __LINE__;
        const auto* got_child = mat->FindChild(L"text");
        // Specific producer mutation target (#672): omitting child identity in copy_identity fails here.
        if (!got_child || got_child->Id() != child_id || text_of(got_child->Name()) != "Child") {
            return __LINE__;
        }
        if (text_of(got_child->ChildSlotName()) != "text") return __LINE__;
        if (got_child->GetParameter(L"text-double-amount").AsDouble() != 0.25) return __LINE__;

        const Bytes got_rdk = rdk_document_xml(reopened);
        const std::string got_rdk_str(reinterpret_cast<const char*>(got_rdk.data()), got_rdk.size());
        if (got_rdk_str.find("<altitude type=\"double\">11</altitude>") == std::string::npos) {
            return __LINE__;
        }
        const auto got_rows = rows(reopened);
        if (got_rows.size() != 1 || got_rows[0].attributes->m_uuid != target_obj_id) return __LINE__;
        const std::string got_comment = reopened.m_sStartSectionComments.Array()
                                          ? std::string(reopened.m_sStartSectionComments.Array())
                                          : std::string();
        if (got_comment != "TargetStartSection") return __LINE__;
        if (source_archive != source_archive_before) return __LINE__;
        if (target_archive != target_archive_before) return __LINE__;
        if (records(reopened_src) != source_records_before) return __LINE__;

        // Close-and-drain lifecycle: BUSY while leases active, CLOSED rejects new acquisitions.
        if (narwhal_render_bundle_close_v1() != NRB_BUSY) return __LINE__;
        uint64_t rejected = 999;
        if (narwhal_render_bundle_extract_v1(&ext, &rejected) != NRB_CLOSED || rejected != 999) {
            return __LINE__;
        }
        if (narwhal_render_bundle_release_v1(bundle_token) != NRB_OK) return __LINE__;
        if (narwhal_render_bundle_read_v1(bundle_token, nullptr, 0) != -NRB_STALE) return __LINE__;
        if (narwhal_render_bundle_close_v1() != NRB_BUSY) return __LINE__;
        if (narwhal_render_bundle_release_v1(result_token) != NRB_OK) return __LINE__;
        if (narwhal_render_bundle_close_v1() != NRB_OK) return __LINE__;
        if (narwhal_render_bundle_open_v1() != NRB_OK) return __LINE__;
        return 0;
    } catch (...) {
        return -1;
    }
}

int32_t nrb_test_sdk_descendant_userdata_refusal(void) {
    try {
        ensure_opennurbs_begun();
        if (narwhal_render_bundle_open_v1() != NRB_OK) return __LINE__;
        if (narwhal_render_bundle_sdk_init_v1() != NRB_OK) return __LINE__;

        ONX_Model model;
        auto mat = std::make_unique<ON_RenderMaterial>();
        if (!mat->SetXML(L"<material instance-name=\"Parent\"><texture instance-name=\"Child\" "
                         L"child-slot-name=\"text\"/></material>")) {
            return __LINE__;
        }
        if (!mat->SetId(ON_UuidFromString("71000000-0000-0000-0000-000000000001"))) return __LINE__;
        if (!mat->SetName(L"Parent")) return __LINE__;
        auto* child = mat->FindChild(L"text");
        if (!child || !child->SetId(ON_UuidFromString("71000000-0000-0000-0000-000000000002"))) return __LINE__;
        if (!child->SetName(L"Child")) return __LINE__;
        if (model.AddModelComponentForExperts(mat.get(), true, false, false).IsEmpty()) return __LINE__;
        mat.release();

        const Bytes before_records = records(model);
        const Bytes before_rdk = rdk_document_xml(model);

        // Descendant userdata on child C refuses by C; non-render/source records stay unchanged.
        auto* added_child = const_cast<ON_RenderContent*>(
            ON_RenderContent::Cast(components(model, ON_ModelComponent::Type::RenderContent)[0])
                ->FindChild(L"text"));
        if (!added_child || !added_child->SetUserString(L"PrivateKey", L"RefusedValue")) return __LINE__;
        bool refused = false;
        try {
            (void)copy_render_content(*components(model, ON_ModelComponent::Type::RenderContent)[0]);
        } catch (const std::runtime_error& e) {
            if (std::string(e.what()) == "render content userdata is not mirrored") {
                refused = true;
            }
        }
        if (!refused) return __LINE__;
        added_child->PurgeUserData();
        if (added_child->FirstUserData()) return __LINE__;
        if (rdk_document_xml(model) != before_rdk) return __LINE__;
        if (records(model) != before_records) return __LINE__;
        return 0;
    } catch (...) {
        return -1;
    }
}

int32_t nrb_test_sdk_rejects_stale_xml_and_conflicting_rdk(void) {
    try {
        ensure_opennurbs_begun();
        if (narwhal_render_bundle_open_v1() != NRB_OK) return __LINE__;
        if (narwhal_render_bundle_sdk_init_v1() != NRB_OK) return __LINE__;

        ONX_Model target;
        const Bytes target_archive = write_model_buffer(target);

        auto extract_direct = [&](const Bytes& manifest, uint64_t& out_tok) -> int32_t {
            narwhal_render_bundle_extract_request_v1_t req{};
            req.abi_version = NRB_ABI_VERSION;
            req.record_size = static_cast<uint32_t>(sizeof req);
            req.flags = NRB_EXTRACT_DIRECT_MANIFEST;
            req.input_bytes = manifest.data();
            req.input_len = manifest.size();
            return narwhal_render_bundle_extract_v1(&req, &out_tok);
        };

        auto replace_with = [&](uint64_t tok, uint64_t& res_tok) -> int32_t {
            narwhal_render_bundle_replace_request_v1_t rep{};
            rep.abi_version = NRB_ABI_VERSION;
            rep.record_size = static_cast<uint32_t>(sizeof rep);
            rep.bundle_token = tok;
            rep.target_archive = target_archive.data();
            rep.target_archive_len = target_archive.size();
            return narwhal_render_bundle_replace_v1(&rep, &res_tok);
        };

        // 1. Stale instance-name in XML rewritten by ONX_Model::Write is rejected.
        uint64_t stale_tok = 0, stale_res = 999;
        const std::string stale_xml =
            "<material instance-name=\"Parent\" instance-id=\"70000000-0000-0000-0000-000000000001\">"
            "<texture instance-name=\"StaleChild\" instance-id=\"70000000-0000-0000-0000-000000000002\" "
            "child-slot-name=\"text\"/></material>";
        const Bytes stale_m = build_direct_manifest_cpp(stale_xml, "", true);
        if (extract_direct(stale_m, stale_tok) != NRB_OK) return __LINE__;
        if (replace_with(stale_tok, stale_res) != NRB_INVALID || stale_res != 999) return __LINE__;
        if (narwhal_render_bundle_release_v1(stale_tok) != NRB_OK) return __LINE__;

        // 2. Conflicting derived material section in RDK XML with 0 content records is rejected.
        uint64_t conflict_tok = 0, conflict_res = 999;
        const Bytes conflict_m = build_direct_manifest_cpp(
            "",
            "<rdk-doc><render-content><material instance-name=\"Ghost\"/></render-content></rdk-doc>",
            false);
        if (extract_direct(conflict_m, conflict_tok) != NRB_OK) return __LINE__;
        if (replace_with(conflict_tok, conflict_res) != NRB_INVALID || conflict_res != 999) return __LINE__;
        if (narwhal_render_bundle_release_v1(conflict_tok) != NRB_OK) return __LINE__;

        // 3. Pure independent ground-plane XML with consistent canonical content XML succeeds cleanly.
        ONX_Model canonical_src;
        {
            auto m = std::make_unique<ON_RenderMaterial>();
            if (!m->SetXML(L"<material><texture child-slot-name=\"text\"/></material>")) return __LINE__;
            if (!m->SetId(ON_UuidFromString("70000000-0000-0000-0000-000000000001"))) return __LINE__;
            if (!m->SetName(L"Parent")) return __LINE__;
            auto* ch = m->FindChild(L"text");
            if (!ch || !ch->SetId(ON_UuidFromString("70000000-0000-0000-0000-000000000002"))
                || !ch->SetName(L"Child")) {
                return __LINE__;
            }
            if (canonical_src.AddModelComponentForExperts(m.get(), true, false, false).IsEmpty()) {
                return __LINE__;
            }
            m.release();
        }
        const Bytes canonical_arch = write_model_buffer(canonical_src);
        ONX_Model canonical_reopened;
        {
            ON_Read3dmBufferArchive arch(canonical_arch.size(), canonical_arch.data(), false, 0, 0);
            if (!canonical_reopened.Read(arch)) return __LINE__;
        }
        const auto* canonical_rc = ON_RenderContent::Cast(
            components(canonical_reopened, ON_ModelComponent::Type::RenderContent)[0]);
        if (!canonical_rc) return __LINE__;
        const std::string canonical_xml = text_of(canonical_rc->XML(true));
        const Bytes ok_m = build_direct_manifest_cpp(
            canonical_xml,
            "<rdk-doc><ground-plane><enabled type=\"bool\">true</enabled>"
            "<altitude type=\"double\">11</altitude></ground-plane></rdk-doc>",
            true);
        uint64_t ok_tok = 0, ok_res = 0;
        if (extract_direct(ok_m, ok_tok) != NRB_OK) return __LINE__;
        if (replace_with(ok_tok, ok_res) != NRB_OK || ok_res == 0) return __LINE__;
        if (narwhal_render_bundle_release_v1(ok_tok) != NRB_OK) return __LINE__;
        if (narwhal_render_bundle_release_v1(ok_res) != NRB_OK) return __LINE__;

        // 3b. Explicit empty RDK material-section with 1 canonical material is rejected as a conflict.
        const Bytes empty_sec_m = build_direct_manifest_cpp(
            canonical_xml,
            "<rdk-doc><material-section/></rdk-doc>",
            true);
        uint64_t es_tok = 0, es_res = 999;
        if (extract_direct(empty_sec_m, es_tok) != NRB_OK) return __LINE__;
        if (replace_with(es_tok, es_res) != NRB_INVALID || es_res != 999) return __LINE__;
        if (narwhal_render_bundle_release_v1(es_tok) != NRB_OK) return __LINE__;

        // 4. Depth-65 nested XML is bounded and rejected with NRB_LIMIT before SetXML recursion.
        std::string deep_xml = "<material>";
        for (int i = 0; i < 65; ++i) deep_xml += "<texture>";
        for (int i = 0; i < 65; ++i) deep_xml += "</texture>";
        deep_xml += "</material>";
        if (xml_within_depth_bounds(deep_xml)) return __LINE__;
        return 0;
    } catch (...) {
        return -1;
    }
}

}  // extern "C"

#ifdef NARWHAL_RENDER_BUNDLE_MAIN
int main() {
    const int32_t a = nrb_test_sdk_literal_roundtrip();
    if (a != 0) {
        std::fprintf(stderr, "nrb_test_sdk_literal_roundtrip failed at %d\n", a);
        return 1;
    }
    const int32_t b = nrb_test_sdk_descendant_userdata_refusal();
    if (b != 0) {
        std::fprintf(stderr, "nrb_test_sdk_descendant_userdata_refusal failed at %d\n", b);
        return 1;
    }
    const int32_t c = nrb_test_sdk_rejects_stale_xml_and_conflicting_rdk();
    if (c != 0) {
        std::fprintf(stderr, "nrb_test_sdk_rejects_stale_xml_and_conflicting_rdk failed at %d\n", c);
        return 1;
    }
    return 0;
}
#endif
