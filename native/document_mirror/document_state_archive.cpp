// SPDX-License-Identifier: GPL-3.0-or-later
// SDK-only document-state snapshot archive glue (#673, OURS policy).
//
// Operates strictly on same-runtime openNURBS SDK objects (`ONX_Model`,
// `ON_3dmProperties`, `ON_3dmSettings`, `ON_UserStringList`, `ON_XMLNode`,
// `ON_Read/Write3dmBufferArchive`) WITHOUT CPython initialization, `PyObject*`,
// or cross-image `ONX_Model` pointers.
//
// Extraction uses CONST writers only -- NEVER `ONX_Model::Write`,
// `UpdateRDKUserData`, or `NewRevision`, so a never-saved model keeps
// `m_revision_count == 0` across repeated extractions.

#if __has_include("opennurbs.h")
#include "opennurbs.h"
#include "opennurbs_extensions.h"
#else
#include "../lib/opennurbs/opennurbs.h"
#include "../lib/opennurbs/opennurbs_extensions.h"
#endif

#include "include/narwhal_document_state_archive.h"

#include <algorithm>
#include <cstdint>
#include <cstring>
#include <limits>
#include <memory>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#if defined(_WIN32)
#define NARWHAL_DSA_CPP_EXPORT extern "C" __declspec(dllexport)
#else
#define NARWHAL_DSA_CPP_EXPORT extern "C" __attribute__((visibility("default")))
#endif

// Ours (static openNURBS): RDK document XML node accessor.
ON_XMLNode& ON_GetRdkDocNode(const ON_3dmRenderSettings& rs);

namespace narwhal {
namespace document_state_archive {

void restore_settings(const ON_3dmSettings& from, ON_3dmSettings& to);

namespace {

constexpr int kArchive3dmVersion = 80;
constexpr size_t kMaxSectionBytes = 512u * 1024 * 1024;
constexpr size_t kMaxSnapshotBytes = 512u * 1024 * 1024;
constexpr size_t kSnapHeaderBytes = 24;
constexpr size_t kSnapSectionHeaderBytes = 12;
constexpr size_t kArchiveHeaderBytes = 96;
constexpr size_t kArchiveSectionPrefixBytes = 32;

// Explicit template instantiation may name private members per C++17 [temp.spec.general].
template <class Tag, typename Tag::type Member>
struct Expose {
  friend typename Tag::type get(Tag) { return Member; }
};
struct StringsTag {
  using type = ON_DocumentUserStringList* ONX_Model::*;
  friend type get(StringsTag);
};
template struct Expose<StringsTag, &ONX_Model::m_model_user_string_list>;

struct RenderPrivateTag {
  using type = ON_3dmRenderSettingsPrivate* ON_3dmRenderSettings::*;
  friend type get(RenderPrivateTag);
};
template struct Expose<RenderPrivateTag, &ON_3dmRenderSettings::m_private>;

// Bounded openNURBS write buffer archive preserving upstream seek/backpatch semantics.
class BoundedWriteArchive : public ON_Write3dmBufferArchive {
 public:
  const size_t limit;
  bool exceeded = false;
  explicit BoundedWriteArchive(size_t budget)
      : ON_Write3dmBufferArchive(0, budget, kArchive3dmVersion, ON::Version()),
        limit(budget) {}

 protected:
  size_t Internal_WriteOverride(size_t size, const void* data) override {
    const auto position = Internal_CurrentPositionOverride();
    if (position > limit || size > limit - static_cast<size_t>(position)) {
      exceeded = true;
      return 0;
    }
    return ON_Write3dmBufferArchive::Internal_WriteOverride(size, data);
  }
};

void put_u32(std::string& out, uint32_t value) {
  for (int i = 0; i < 4; ++i) {
    out.push_back(static_cast<char>((value >> (8 * i)) & 0xffu));
  }
}

void put_u64(std::string& out, uint64_t value) {
  for (int i = 0; i < 8; ++i) {
    out.push_back(static_cast<char>((value >> (8 * i)) & 0xffu));
  }
}

uint32_t read_u32(const uint8_t* ptr) {
  uint32_t value = 0;
  std::memcpy(&value, ptr, sizeof(value));
  return value;
}

uint64_t read_u64(const uint8_t* ptr) {
  uint64_t value = 0;
  std::memcpy(&value, ptr, sizeof(value));
  return value;
}

struct SnapshotBuilder {
  std::string body;
  uint32_t count = 0;

  size_t remaining() const {
    const size_t overhead = kSnapHeaderBytes + kSnapSectionHeaderBytes;
    return body.size() <= kMaxSnapshotBytes - overhead
               ? kMaxSnapshotBytes - overhead - body.size()
               : 0;
  }

  int32_t add(uint32_t tag, const void* data, size_t size) {
    const size_t overhead = kSnapHeaderBytes + kSnapSectionHeaderBytes;
    if (body.size() > kMaxSnapshotBytes - overhead || size > kMaxSectionBytes ||
        size > remaining()) {
      return NARWHAL_DSA_LIMIT;
    }
    put_u32(body, tag);
    put_u64(body, static_cast<uint64_t>(size));
    if (size > 0) {
      body.append(static_cast<const char*>(data), size);
    }
    ++count;
    return NARWHAL_DSA_OK;
  }

  template <class T>
  int32_t add_archive(uint32_t tag, const T& value) {
    const size_t budget = remaining();
    if (budget == 0) {
      return NARWHAL_DSA_LIMIT;
    }
    BoundedWriteArchive archive(budget < kMaxSectionBytes ? budget : kMaxSectionBytes);
    const bool written = value.Write(archive);
    if (archive.exceeded) {
      return NARWHAL_DSA_LIMIT;
    }
    if (!written) {
      return NARWHAL_DSA_SDK_ERROR;
    }
    return add(tag, archive.Buffer(), archive.SizeOfArchive());
  }
};

// Serialize a same-runtime `const ONX_Model&` into NWDSNAP1 using CONST writers only.
int32_t build_snapshot(const ONX_Model& model, std::string& out) {
  SnapshotBuilder builder;
  int32_t rc = builder.add_archive(NARWHAL_DSA_SECTION_PROPERTIES, model.m_properties);
  if (rc != NARWHAL_DSA_OK) return rc;
  // Write a private copy of settings so userdata with DeleteAfterWrite cannot mutate `model`.
  ON_3dmSettings settings_copy(model.m_settings);
  restore_settings(model.m_settings, settings_copy);
  rc = builder.add_archive(NARWHAL_DSA_SECTION_SETTINGS, settings_copy);
  if (rc != NARWHAL_DSA_OK) return rc;

  if (const ON_DocumentUserStringList* list = model.*get(StringsTag())) {
    for (const ON_UserData* item = list->FirstUserData(); item; item = item->Next()) {
      const auto* strings = ON_UserStringList::Cast(item);
      if (!strings) {
        return NARWHAL_DSA_SDK_ERROR;
      }
      rc = builder.add_archive(NARWHAL_DSA_SECTION_DOCUMENT_STRINGS, *strings);
      if (rc != NARWHAL_DSA_OK) return rc;
    }
  }

  const ON_3dmRenderSettings& render = model.m_settings.m_RenderSettings;
  if (render.*get(RenderPrivateTag()) != nullptr) {
    const ON_XMLNode& node = ON_GetRdkDocNode(render);
    const ON__UINT32 count = node.WriteToStream(nullptr, 0, true, false, false);
    if (count > kMaxSectionBytes / sizeof(wchar_t) ||
        count > builder.remaining() / sizeof(wchar_t)) {
      return NARWHAL_DSA_LIMIT;
    }
    std::vector<wchar_t> xml(static_cast<size_t>(count) + 1, L'\0');
    if (node.WriteToStream(xml.data(), count + 1, true, false, false) != count) {
      return NARWHAL_DSA_SDK_ERROR;
    }
    rc = builder.add(NARWHAL_DSA_SECTION_RDK_XML, xml.data(),
                     static_cast<size_t>(count) * sizeof(wchar_t));
    if (rc != NARWHAL_DSA_OK) return rc;
  }

  out.assign("NWDSNAP1", 8);
  put_u32(out, NARWHAL_DSA_ABI_VERSION);
  put_u32(out, static_cast<uint32_t>(sizeof(wchar_t)));
  put_u32(out, static_cast<uint32_t>(kArchive3dmVersion));
  put_u32(out, builder.count);
  out += builder.body;
  if (out.size() > kMaxSnapshotBytes) {
    return NARWHAL_DSA_LIMIT;
  }
  return NARWHAL_DSA_OK;
}

template <class T>
bool read_archive_value(T& value, const uint8_t* bytes, size_t len) {
  ON_Read3dmBufferArchive archive(len, bytes, false, kArchive3dmVersion, ON::Version());
  return value.Read(archive);
}

bool apply_rdk_xml(ON_3dmRenderSettings& render, const uint8_t* bytes, size_t len) {
  if (len == 0) {
    return true;
  }
  if (len % sizeof(wchar_t) != 0) {
    return false;
  }
  std::vector<wchar_t> xml(len / sizeof(wchar_t) + 1, L'\0');
  std::memcpy(xml.data(), bytes, len);
  // Two-pass read preserves XML attribute order (ReadFromStream prepends attributes).
  ON_3dmRenderSettings reversed;
  if (ON_XMLNode::ReadError ==
      ON_GetRdkDocNode(reversed).ReadFromStream(xml.data(), false, true)) {
    return false;
  }
  const ON_wString text = ON_GetRdkDocNode(reversed).String();
  if (ON_XMLNode::ReadError ==
      ON_GetRdkDocNode(render).ReadFromStream(static_cast<const wchar_t*>(text), false, true)) {
    return false;
  }
  return true;
}

void restore_goo_leaf(const ON_Object& source, ON_Object& target) {
  for (auto* item = target.FirstUserData(); item; item = item->Next()) {
    auto* goo = ON_UnknownUserData::Cast(item);
    if (!goo) continue;
    const auto* original =
        dynamic_cast<const ON_UnknownUserData*>(source.GetUserData(goo->m_userdata_uuid));
    if (!original || original->m_unknownclass_uuid != goo->m_unknownclass_uuid ||
        original->m_sizeof_buffer != goo->m_sizeof_buffer ||
        original->m_3dm_opennurbs_version_number != goo->m_3dm_opennurbs_version_number ||
        (goo->m_sizeof_buffer > 0 &&
         std::memcmp(original->m_buffer, goo->m_buffer,
                     static_cast<size_t>(goo->m_sizeof_buffer)) != 0)) {
      throw std::runtime_error("unknown native userdata changed in transfer");
    }
    goo->m_3dm_version = original->m_3dm_version;
  }
}

void restore_userdata_order(const ON_Object& source, ON_Object& target) {
  std::vector<ON_UserData*> order;
  for (const auto* item = source.FirstUserData(); item; item = item->Next()) {
    auto* match = target.GetUserData(item->m_userdata_uuid);
    if (!match) return;
    order.push_back(match);
  }
  size_t count = 0;
  for (const auto* u = target.FirstUserData(); u; u = u->Next()) ++count;
  if (count != order.size() || count < 2) return;
  for (auto* u : order) {
    if (!target.DetachUserData(u)) throw std::runtime_error("cannot reorder userdata");
  }
  for (auto it = order.rbegin(); it != order.rend(); ++it) {
    if (!target.AttachUserData(*it)) throw std::runtime_error("cannot reattach userdata");
  }
}

void restore_nested_leaf(const ON_Object* from, const ON_Object* to) {
  if (!from || !to) return;
  auto* copy = const_cast<ON_Object*>(to);
  restore_goo_leaf(*from, *copy);
  restore_userdata_order(*from, *copy);
}

struct SectionSlice {
  uint32_t tag = 0;
  const uint8_t* data = nullptr;
  size_t len = 0;
};

struct ParsedArchive {
  SectionSlice properties;
  SectionSlice settings;
  std::vector<SectionSlice> doc_strings;
  bool has_rdk_xml = false;
  SectionSlice rdk_xml;
};

bool parse_serialized_archive(const uint8_t* bytes, size_t len, ParsedArchive& out) {
  if (!bytes || len < kArchiveHeaderBytes) {
    return false;
  }
  const uint32_t abi = read_u32(bytes);
  const uint32_t header_size = read_u32(bytes + 4);
  const uint32_t wchar_size = read_u32(bytes + 40);
  const uint32_t section_count = read_u32(bytes + 44);
  const uint64_t total_bytes = read_u64(bytes + 48);
  if (abi != NARWHAL_DSA_ABI_VERSION || header_size != kArchiveHeaderBytes ||
      wchar_size != static_cast<uint32_t>(sizeof(wchar_t)) ||
      total_bytes != static_cast<uint64_t>(len) || section_count < 2) {
    return false;
  }

  size_t at = kArchiveHeaderBytes;
  uint32_t prev_tag = 0;
  bool saw_props = false;
  bool saw_settings = false;
  for (uint32_t i = 0; i < section_count; ++i) {
    if (len - at < kArchiveSectionPrefixBytes) {
      return false;
    }
    const uint32_t sec_abi = read_u32(bytes + at);
    const uint32_t sec_size = read_u32(bytes + at + 4);
    const uint32_t tag = read_u32(bytes + at + 8);
    const uint32_t flags = read_u32(bytes + at + 12);
    const uint64_t payload_len = read_u64(bytes + at + 16);
    if (sec_abi != NARWHAL_DSA_ABI_VERSION || flags != 0 ||
        sec_size < kArchiveSectionPrefixBytes ||
        payload_len != static_cast<uint64_t>(sec_size - kArchiveSectionPrefixBytes) ||
        static_cast<size_t>(sec_size) > len - at) {
      return false;
    }
    const bool in_order =
        (tag == NARWHAL_DSA_SECTION_PROPERTIES && prev_tag == 0) ||
        (tag == NARWHAL_DSA_SECTION_SETTINGS && prev_tag == NARWHAL_DSA_SECTION_PROPERTIES) ||
        (tag == NARWHAL_DSA_SECTION_DOCUMENT_STRINGS &&
         (prev_tag == NARWHAL_DSA_SECTION_SETTINGS ||
          prev_tag == NARWHAL_DSA_SECTION_DOCUMENT_STRINGS)) ||
        (tag == NARWHAL_DSA_SECTION_RDK_XML &&
         (prev_tag == NARWHAL_DSA_SECTION_SETTINGS ||
          prev_tag == NARWHAL_DSA_SECTION_DOCUMENT_STRINGS));
    if (!in_order) {
      return false;
    }
    const SectionSlice slice{tag, bytes + at + kArchiveSectionPrefixBytes,
                             static_cast<size_t>(payload_len)};
    switch (tag) {
      case NARWHAL_DSA_SECTION_PROPERTIES:
        out.properties = slice;
        saw_props = true;
        break;
      case NARWHAL_DSA_SECTION_SETTINGS:
        out.settings = slice;
        saw_settings = true;
        break;
      case NARWHAL_DSA_SECTION_DOCUMENT_STRINGS:
        out.doc_strings.push_back(slice);
        break;
      case NARWHAL_DSA_SECTION_RDK_XML:
        out.has_rdk_xml = true;
        out.rdk_xml = slice;
        break;
      default:
        return false;
    }
    prev_tag = tag;
    at += static_cast<size_t>(sec_size);
  }
  return at == len && saw_props && saw_settings;
}

struct RestoreContext {
  ONX_Model* target = nullptr;
  const ON_3dmSettings* provenance_settings = nullptr;
};

int32_t apply_restore_callback(void* ctx, const uint8_t* archive_bytes, size_t archive_len) {
  try {
    auto* restore = static_cast<RestoreContext*>(ctx);
    if (!restore || !restore->target ||
        restore->provenance_settings == &restore->target->m_settings) {
      return -1;
    }
    ParsedArchive parsed;
    if (!parse_serialized_archive(archive_bytes, archive_len, parsed)) {
      return -1;
    }

    // Stage into a fresh temporary ONX_Model so any read failure leaves `target` untouched.
    ONX_Model staged;
    if (!read_archive_value(staged.m_properties, parsed.properties.data, parsed.properties.len)) {
      return -1;
    }
    if (!read_archive_value(staged.m_settings, parsed.settings.data, parsed.settings.len)) {
      return -1;
    }
    for (const auto& s : parsed.doc_strings) {
      ON_UserStringList strings;
      if (!read_archive_value(strings, s.data, s.len)) {
        return -1;
      }
      for (int i = 0; i < strings.m_e.Count(); ++i) {
        if (strings.m_e[i].m_key.IsEmpty() ||
            !staged.SetDocumentUserString(strings.m_e[i].m_key,
                                          strings.m_e[i].m_string_value)) {
          return -1;
        }
      }
    }
    if (parsed.has_rdk_xml &&
        !apply_rdk_xml(staged.m_settings.m_RenderSettings, parsed.rdk_xml.data,
                       parsed.rdk_xml.len)) {
      return -1;
    }
    // Validate provenance restoration in staging BEFORE mutating `target`.
    if (restore->provenance_settings) {
      restore_settings(*restore->provenance_settings, staged.m_settings);
    }

    // Commit staged state onto `target` without a second decode/XML parse.
    ONX_Model& target = *restore->target;
    target.m_properties = staged.m_properties;
    target.m_settings = staged.m_settings;
    restore_settings(
        restore->provenance_settings ? *restore->provenance_settings : staged.m_settings,
        target.m_settings);

    ON_ClassArray<ON_UserString> existing_strings;
    target.GetDocumentUserStrings(existing_strings);
    for (int i = 0; i < existing_strings.Count(); ++i) {
      target.SetDocumentUserString(existing_strings[i].m_key, nullptr);
    }
    ON_ClassArray<ON_UserString> restored_strings;
    staged.GetDocumentUserStrings(restored_strings);
    for (int i = 0; i < restored_strings.Count(); ++i) {
      if (!target.SetDocumentUserString(restored_strings[i].m_key,
                                        restored_strings[i].m_string_value)) {
        return -1;
      }
    }
    return 0;
  } catch (...) {
    return -1;
  }
}

}  // namespace

void restore_settings(const ON_3dmSettings& from, ON_3dmSettings& to) {
  restore_nested_leaf(&from.m_RenderSettings, &to.m_RenderSettings);
  const std::pair<const ON_ClassArray<ON_3dmView>*, ON_ClassArray<ON_3dmView>*> views[] = {
      {&from.m_named_views, &to.m_named_views}, {&from.m_views, &to.m_views}};
  for (const auto& [a, b] : views) {
    if (a->Count() == b->Count()) {
      for (int i = 0; i < b->Count(); ++i) {
        restore_nested_leaf(&(*a)[i].m_vp, &(*b)[i].m_vp);
      }
    }
  }
}

int32_t create_from_model(const ONX_Model& model, const uint8_t document_id[16],
                          uint64_t* out_token) {
  if (!out_token) {
    return NARWHAL_DSA_INVALID;
  }
  try {
    std::string raw;
    const int32_t snap_rc = build_snapshot(model, raw);
    if (snap_rc != NARWHAL_DSA_OK) {
      return snap_rc;
    }
    narwhal_document_state_archive_extract_v1_t req{};
    req.abi_version = NARWHAL_DSA_ABI_VERSION;
    req.record_size = static_cast<uint32_t>(sizeof(req));
    req.wchar_size = static_cast<uint32_t>(sizeof(wchar_t));
    req.flags = 0;
    if (document_id) {
      std::memcpy(req.document_id, document_id, sizeof(req.document_id));
    }
    req.snapshot_bytes = reinterpret_cast<const uint8_t*>(raw.data());
    req.snapshot_len = static_cast<uint64_t>(raw.size());
    return narwhal_document_state_archive_extract_v1(&req, out_token);
  } catch (...) {
    return NARWHAL_DSA_PANIC;
  }
}

int64_t read_archive(uint64_t token, uint8_t* output, size_t capacity) {
  return narwhal_document_state_archive_read_v1(token, output, capacity);
}

int32_t restore_private_model(uint64_t token, ONX_Model& target,
                              const uint8_t expected_document_id[16],
                              const ON_3dmSettings* provenance_settings) {
  try {
    RestoreContext ctx{&target, provenance_settings};
    narwhal_document_state_archive_restore_private_v1_t req{};
    req.abi_version = NARWHAL_DSA_ABI_VERSION;
    req.record_size = static_cast<uint32_t>(sizeof(req));
    req.token = token;
    req.expected_generation = 0;
    req.expected_wchar_size = static_cast<uint32_t>(sizeof(wchar_t));
    req.flags = expected_document_id ? NARWHAL_DSA_RESTORE_FLAG_CHECK_DOCUMENT_ID : 0u;
    if (expected_document_id) {
      std::memcpy(req.expected_document_id, expected_document_id,
                  sizeof(req.expected_document_id));
    }
    req.apply_cb = apply_restore_callback;
    req.apply_ctx = &ctx;
    return narwhal_document_state_archive_restore_private_v1(&req);
  } catch (...) {
    return NARWHAL_DSA_PANIC;
  }
}

int32_t release_archive(uint64_t token) {
  return narwhal_document_state_archive_release_v1(token);
}

}  // namespace document_state_archive
}  // namespace narwhal

// Native same-runtime SDK acceptance witness (no CPython initialization required).
// Returns 0 on success, or nonzero line number on failure.
NARWHAL_DSA_CPP_EXPORT int narwhal_document_state_archive_sdk_self_test_v1(void) {
  using namespace narwhal::document_state_archive;
  struct TokenGuard {
    uint64_t token = 0;
    ~TokenGuard() {
      if (token != 0) {
        (void)release_archive(token);
      }
    }
    void disarm() { token = 0; }
  };
  try {
    ON::Begin();

    // 0. Never-saved SDK model without RDK private node stays revision 0 and
    //    does not lazily allocate RDK private state across repeated extractions.
    {
      ONX_Model bare;
      if (bare.m_properties.m_RevisionHistory.m_revision_count != 0) return __LINE__;
      TokenGuard g1, g2;
      if (create_from_model(bare, nullptr, &g1.token) != NARWHAL_DSA_OK) return __LINE__;
      if (create_from_model(bare, nullptr, &g2.token) != NARWHAL_DSA_OK) return __LINE__;
      if (bare.m_properties.m_RevisionHistory.m_revision_count != 0) return __LINE__;
      if (bare.m_userdata_table.Count() != 0) return __LINE__;
      if (bare.m_settings.m_RenderSettings.*get(RenderPrivateTag()) != nullptr) return __LINE__;
      if (release_archive(g1.token) != NARWHAL_DSA_OK) return __LINE__;
      g1.disarm();
      if (release_archive(g2.token) != NARWHAL_DSA_OK) return __LINE__;
      g2.disarm();
    }

    // 1. Never-saved SDK model with full state: revision 0 stays 0 after repeated extraction.
    ONX_Model source;
    if (source.m_properties.m_RevisionHistory.m_revision_count != 0) return __LINE__;
    source.m_properties.m_Application.m_application_name = L"Narwhal3D-SDK";
    source.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance = 0.125;
    if (!source.SetDocumentUserString(L"k", L"v")) return __LINE__;

    auto layer = std::make_unique<ON_Layer>();
    const ON_UUID layer_id = ON_UuidFromString("4c4c4c4c-0000-0000-0000-000000000001");
    if (!layer->SetId(layer_id) || !layer->SetName(L"L")) return __LINE__;
    if (source.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
    layer.release();
    source.m_settings.SetCurrentLayerId(layer_id);

    ON_XMLNode& rdk_doc = ON_GetRdkDocNode(source.m_settings.m_RenderSettings);
    auto* rdk_node = rdk_doc.AttachChildNode(new ON_XMLNode(L"narwhal-dsa-fixture"));
    rdk_node->AttachProperty(new ON_XMLProperty(L"alpha", L"1"));
    rdk_node->AttachProperty(new ON_XMLProperty(L"beta", L"2"));

    const uint8_t doc_id[16] = {
        0x67, 0x30, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x73,
    };

    TokenGuard g1, g2;
    if (create_from_model(source, doc_id, &g1.token) != NARWHAL_DSA_OK) return __LINE__;
    if (source.m_properties.m_RevisionHistory.m_revision_count != 0) return __LINE__;
    if (source.m_userdata_table.Count() != 0) return __LINE__;

    if (create_from_model(source, doc_id, &g2.token) != NARWHAL_DSA_OK) return __LINE__;
    if (source.m_properties.m_RevisionHistory.m_revision_count != 0) return __LINE__;
    if (source.m_userdata_table.Count() != 0) return __LINE__;
    if (g1.token == 0 || g2.token == 0 || g1.token == g2.token) return __LINE__;

    // 2. Caller-capacity read semantics: query length, insufficient capacity untouched, full read.
    const int64_t required = read_archive(g1.token, nullptr, 0);
    if (required <= static_cast<int64_t>(kArchiveHeaderBytes)) return __LINE__;
    std::vector<uint8_t> small_buf(16, 0xA5u);
    const int64_t small_rc = read_archive(g1.token, small_buf.data(), small_buf.size());
    if (small_rc != required) return __LINE__;
    for (uint8_t b : small_buf) {
      if (b != 0xA5u) return __LINE__;
    }
    std::vector<uint8_t> full_buf(static_cast<size_t>(required), 0u);
    if (read_archive(g1.token, full_buf.data(), full_buf.size()) != required) return __LINE__;

    // 3. Restore onto a private ONX_Model with dirty initial state.
    ONX_Model target;
    target.m_properties.m_RevisionHistory.m_revision_count = 5;
    target.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance = 0.5;
    if (!target.SetDocumentUserString(L"stale", L"drop-me")) return __LINE__;

    if (restore_private_model(g1.token, target, doc_id, nullptr) != NARWHAL_DSA_OK) return __LINE__;

    // Independent SDK field reads on `target`.
    if (target.m_properties.m_RevisionHistory.m_revision_count != 0) return __LINE__;
    if (!ON_wString::EqualOrdinal(target.m_properties.m_Application.m_application_name,
                                  L"Narwhal3D-SDK", false)) {
      return __LINE__;
    }
    if (target.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance != 0.125) return __LINE__;
    if (target.m_settings.CurrentLayerId() != layer_id) return __LINE__;

    ON_wString restored_val;
    if (!target.GetDocumentUserString(L"k", restored_val)) return __LINE__;
    if (!ON_wString::EqualOrdinal(restored_val, L"v", false)) return __LINE__;
    ON_wString stale_val;
    if (target.GetDocumentUserString(L"stale", stale_val)) return __LINE__;

    const ON_wString target_xml =
        ON_GetRdkDocNode(target.m_settings.m_RenderSettings).String();
    const ON_String target_xml_utf8(target_xml);
    if (!target_xml_utf8.Array() ||
        std::string(target_xml_utf8.Array()).find("narwhal-dsa-fixture") == std::string::npos) {
      return __LINE__;
    }

    // 4. Release once -> OK, release again -> ABSENT, read after release -> -ABSENT.
    const uint64_t released_token = g1.token;
    if (release_archive(g1.token) != NARWHAL_DSA_OK) return __LINE__;
    g1.disarm();
    if (release_archive(released_token) != NARWHAL_DSA_ABSENT) return __LINE__;
    if (read_archive(released_token, nullptr, 0) != -NARWHAL_DSA_ABSENT) return __LINE__;
    if (release_archive(g2.token) != NARWHAL_DSA_OK) return __LINE__;
    g2.disarm();

    return 0;
  } catch (...) {
    return -1;
  }
}
