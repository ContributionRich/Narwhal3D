// SPDX-License-Identifier: GPL-3.0-or-later
//
// SDK glue for the A1 native view discriminated SDK geometry and exact-master
// pages API (#675). Pure openNURBS + C ABI; does not require CPython.
//
// Responsibilities:
//  - Extract exact openNURBS object archives (`ON_Write3dmBufferArchive`, v80)
//    and `Narwhal3D:KernelShape` master keys from an `ONX_Model` using safe
//    RTTI (`ON_UserStringList`) without cross-library `ON_ClassId::Cast`.
//  - Acquire explicitly owned master copies from caller-supplied
//    `narwhal_master_store_info_v1` / `narwhal_master_store_read_v1` functions
//    OUTSIDE any Rust lock, freezing all parts before calling
//    `narwhal_geometry_records_open_v1`.
//  - Independently reopen emitted `SDK_GEOMETRY` / `DISPLAY_PROXY` archives via
//    `ON_Read3dmBufferArchive::ReadObject` to verify exact openNURBS payloads.

#include "include/narwhal_geometry_records.h"

#if defined(__has_include)
#if __has_include("opennurbs.h")
#include "opennurbs.h"
#elif __has_include("lib/opennurbs/opennurbs.h")
#include "lib/opennurbs/opennurbs.h"
#else
#include "bindings.h"
#endif
#else
#include "opennurbs.h"
#endif

#include <algorithm>
#include <array>
#include <cstdint>
#include <cstring>
#include <exception>
#include <limits>
#include <map>
#include <memory>
#include <set>
#include <stdexcept>
#include <string>
#include <vector>

extern "C" void nwm_sha256(const uint8_t* data, size_t len, uint8_t* out);

namespace narwhal::geometry_records_sdk {

constexpr uint32_t kArchive3dmVersion = 80;
constexpr size_t kMaxArchiveBytes = 128u * 1024u * 1024u;
constexpr size_t kMaxMasterKeyBytes = 256u;
constexpr size_t kMaxWrapperBytes = 64u;
constexpr size_t kMaxRecipeBytes = 16u * 1024u * 1024u;
constexpr size_t kMaxViewBytes = 512u * 1024u * 1024u;
constexpr size_t kMaxRecords = 100000u;

static_assert(sizeof(narwhal_geometry_record_input_v1_t) == 224 || sizeof(void*) != 8,
              "narwhal_geometry_record_input_v1_t ABI layout");
static_assert(sizeof(narwhal_geometry_records_open_request_v1_t) == 56 || sizeof(void*) != 8,
              "narwhal_geometry_records_open_request_v1_t ABI layout");
static_assert(sizeof(narwhal_geometry_records_refusal_v1_t) == 288,
              "narwhal_geometry_records_refusal_v1_t ABI layout");
static_assert(sizeof(narwhal_geometry_records_page_info_v1_t) == 48,
              "narwhal_geometry_records_page_info_v1_t ABI layout");

using MasterStoreInfoFn = int32_t (*)(const uint8_t* key, size_t key_len, uint64_t* generation,
                                      uint64_t* data_len, uint8_t* sha256, uint8_t* has_recipe);
using MasterStoreReadFn = int64_t (*)(const uint8_t* key, size_t key_len, uint32_t part,
                                      uint64_t expected_generation, uint8_t* output,
                                      size_t capacity);

struct MasterStoreReaders {
  MasterStoreInfoFn info = nullptr;
  MasterStoreReadFn read = nullptr;
};

struct FrozenRecordStorage {
  uint32_t repr_kind = 0;
  uint32_t flags = 0;
  std::array<uint8_t, 16> uuid{};
  std::array<uint8_t, 16> master_uuid{};
  uint32_t sdk_archive_version = 0;
  uint64_t generation = 0;
  uint64_t read_generation = 0;
  uint64_t expected_primary_len = 0;
  std::vector<uint8_t> primary;
  std::array<uint8_t, 32> primary_sha256{};
  std::string key;
  std::string wrapper;
  std::string recipe;
  std::vector<uint8_t> proxy;
  std::array<uint8_t, 32> proxy_sha256{};
};

inline uint32_t read_u32_le(const uint8_t* p) {
  return static_cast<uint32_t>(p[0]) | (static_cast<uint32_t>(p[1]) << 8) |
         (static_cast<uint32_t>(p[2]) << 16) | (static_cast<uint32_t>(p[3]) << 24);
}

inline uint64_t read_u64_le(const uint8_t* p) {
  uint64_t out = 0;
  for (int i = 0; i < 8; ++i) {
    out |= static_cast<uint64_t>(p[i]) << (8 * i);
  }
  return out;
}

inline std::array<uint8_t, 16> uuid_to_bytes(const ON_UUID& id) {
  char text[37] = {};
  ON_UuidToString(id, text);
  std::array<uint8_t, 16> out{};
  auto hex_val = [](char c) -> uint8_t {
    if (c >= '0' && c <= '9') return static_cast<uint8_t>(c - '0');
    if (c >= 'a' && c <= 'f') return static_cast<uint8_t>(c - 'a' + 10);
    if (c >= 'A' && c <= 'F') return static_cast<uint8_t>(c - 'A' + 10);
    return 0;
  };
  size_t out_idx = 0;
  for (size_t i = 0; i + 1 < 36 && out_idx < 16;) {
    if (text[i] == '-') {
      ++i;
      continue;
    }
    out[out_idx++] = static_cast<uint8_t>((hex_val(text[i]) << 4) | hex_val(text[i + 1]));
    i += 2;
  }
  return out;
}

inline std::array<uint8_t, 32> sha256_bytes(const uint8_t* data, size_t len) {
  std::array<uint8_t, 32> digest{};
  nwm_sha256(data, len, digest.data());
  return digest;
}

inline std::string extract_master_key(const ON_Object& geometry) {
  const auto* list =
      dynamic_cast<const ON_UserStringList*>(geometry.GetUserData(ON_CLASS_ID(ON_UserStringList)));
  if (!list) return {};
  const ON_wString wanted(L"Narwhal3D:KernelShape");
  for (int i = 0; i < list->m_e.Count(); ++i) {
    const auto& entry = list->m_e[i];
    if (!ON_wString::EqualOrdinal(entry.m_key, wanted, true)) continue;
    const ON_String value(entry.m_string_value);
    const auto length = static_cast<size_t>(value.Length());
    if (length == 0 || length > kMaxMasterKeyBytes) {
      throw std::runtime_error("Narwhal3D:KernelShape key length is invalid");
    }
    std::string key(value.Array() ? value.Array() : "", length);
    for (unsigned char c : key) {
      if (c < 0x21 || c > 0x7e) {
        throw std::runtime_error("Narwhal3D:KernelShape key contains non-graphic ASCII byte");
      }
    }
    return key;
  }
  return {};
}

inline std::vector<uint8_t> serialize_sdk_object(const ON_Object& object,
                                                 uint32_t archive_version = kArchive3dmVersion) {
  ON_Write3dmBufferArchive archive(0, kMaxArchiveBytes, static_cast<int>(archive_version),
                                   ON::Version());
  if (!archive.WriteObject(object)) {
    throw std::runtime_error("openNURBS WriteObject failed");
  }
  const auto* raw = static_cast<const uint8_t*>(archive.Buffer());
  const size_t size = archive.SizeOfArchive();
  if (!raw || size == 0) {
    throw std::runtime_error("openNURBS WriteObject produced an empty archive");
  }
  return std::vector<uint8_t>(raw, raw + size);
}

inline std::unique_ptr<ON_Object> reopen_sdk_object(
    const uint8_t* bytes, size_t len, uint32_t archive_version = kArchive3dmVersion) {
  if (!bytes || len == 0) {
    throw std::runtime_error("cannot reopen empty openNURBS archive");
  }
  ON_Read3dmBufferArchive archive(len, bytes, false, static_cast<int>(archive_version),
                                  ON::Version());
  archive.SetReferencedComponentIndexMapping(false);
  ON_Object* raw = nullptr;
  const int rc = archive.ReadObject(&raw);
  std::unique_ptr<ON_Object> owned(raw);
  if (rc != 1 || !owned) {
    throw std::runtime_error("openNURBS ReadObject failed");
  }
  return owned;
}

inline std::vector<uint8_t> read_master_part(MasterStoreReadFn read_fn, const std::string& key,
                                             uint32_t part, uint64_t expected_generation,
                                             size_t max_bytes, uint64_t expected_exact_len = 0) {
  const auto* key_ptr = reinterpret_cast<const uint8_t*>(key.data());
  const int64_t needed = read_fn(key_ptr, key.size(), part, expected_generation, nullptr, 0);
  if (needed <= 0) {
    return {};
  }
  const uint64_t needed_u64 = static_cast<uint64_t>(needed);
  if (needed_u64 > max_bytes || needed_u64 > std::numeric_limits<size_t>::max()) {
    return {};
  }
  if (expected_exact_len != 0 && needed_u64 != expected_exact_len) {
    return {};
  }
  const size_t len = static_cast<size_t>(needed_u64);
  std::vector<uint8_t> out(len);
  const int64_t copied = read_fn(key_ptr, key.size(), part, expected_generation, out.data(), len);
  if (copied != needed) {
    return {};
  }
  return out;
}

struct PinnedMasterEntry {
  uint64_t generation = 0;
  uint64_t read_generation = 0;
  uint64_t expected_primary_len = 0;
  std::vector<uint8_t> primary;
  std::array<uint8_t, 32> primary_sha256{};
  std::string wrapper;
  std::string recipe;
  int32_t early_status = NARWHAL_GEOMETRY_RECORDS_OK;
};

inline void set_refusal(narwhal_geometry_records_refusal_v1_t* refusal, int32_t status,
                        const std::array<uint8_t, 16>& uuid, const char* msg) {
  if (!refusal) return;
  if (refusal->abi_version != NARWHAL_GEOMETRY_RECORDS_ABI_VERSION ||
      refusal->record_size != sizeof(*refusal)) {
    return;
  }
  refusal->status = status;
  std::memcpy(refusal->object_uuid, uuid.data(), 16);
  std::memset(refusal->message, 0, sizeof(refusal->message));
  const size_t raw_len = msg ? std::strlen(msg) : 0;
  const size_t copy_len = std::min(raw_len, sizeof(refusal->message) - 1);
  if (copy_len > 0) {
    std::memcpy(refusal->message, msg, copy_len);
  }
  refusal->message_len = static_cast<uint32_t>(copy_len);
}

inline PinnedMasterEntry pin_master_entry(const std::string& key, const MasterStoreReaders& masters,
                                          std::map<std::string, PinnedMasterEntry>& cache) {
  const auto existing = cache.find(key);
  if (existing != cache.end()) {
    return existing->second;
  }
  PinnedMasterEntry pinned;
  if (!masters.info || !masters.read) {
    cache.emplace(key, pinned);
    return pinned;
  }
  uint64_t generation = 0;
  uint64_t data_len = 0;
  std::array<uint8_t, 32> info_sha{};
  uint8_t has_recipe = 0;
  const int32_t info_rc =
      masters.info(reinterpret_cast<const uint8_t*>(key.data()), key.size(), &generation, &data_len,
                   info_sha.data(), &has_recipe);
  if (info_rc != 0 || generation == 0) {
    pinned.generation = generation;
    cache.emplace(key, pinned);
    return pinned;
  }
  pinned.generation = generation;
  pinned.read_generation = generation;
  pinned.expected_primary_len = data_len;
  pinned.primary_sha256 = info_sha;
  if (data_len > kMaxArchiveBytes) {
    pinned.early_status = NARWHAL_GEOMETRY_RECORDS_LIMIT;
    cache.emplace(key, pinned);
    return pinned;
  }
  if (data_len == 0) {
    cache.emplace(key, pinned);
    return pinned;
  }
  pinned.primary = read_master_part(masters.read, key, 0, generation, kMaxArchiveBytes, data_len);
  const auto wrapper_bytes = read_master_part(masters.read, key, 1, generation, kMaxWrapperBytes);
  pinned.wrapper.assign(wrapper_bytes.begin(), wrapper_bytes.end());
  if (has_recipe != 0) {
    const auto recipe_bytes = read_master_part(masters.read, key, 2, generation, kMaxRecipeBytes);
    pinned.recipe.assign(recipe_bytes.begin(), recipe_bytes.end());
  }
  cache.emplace(key, pinned);
  return pinned;
}

inline FrozenRecordStorage freeze_from_model_row(const ON_Geometry& geometry,
                                                 const ON_3dmObjectAttributes& attributes,
                                                 const MasterStoreReaders& masters,
                                                 std::map<std::string, PinnedMasterEntry>& cache,
                                                 int32_t* early_status) {
  *early_status = NARWHAL_GEOMETRY_RECORDS_OK;
  FrozenRecordStorage rec;
  rec.uuid = uuid_to_bytes(attributes.m_uuid);
  const std::string key = extract_master_key(geometry);
  if (key.empty()) {
    rec.repr_kind = NARWHAL_GEOMETRY_REPR_SDK_GEOMETRY;
    rec.sdk_archive_version = kArchive3dmVersion;
    rec.primary = serialize_sdk_object(geometry, kArchive3dmVersion);
    rec.expected_primary_len = rec.primary.size();
    rec.primary_sha256 = sha256_bytes(rec.primary.data(), rec.primary.size());
    return rec;
  }

  rec.repr_kind = NARWHAL_GEOMETRY_REPR_OCCT_MASTER;
  rec.master_uuid = rec.uuid;
  rec.key = key;

  // Serialize accompanying SDK display proxy first; it is explicitly tagged
  // DISPLAY_PROXY and is NEVER a substitute for BinTools authority.
  rec.proxy = serialize_sdk_object(geometry, kArchive3dmVersion);
  rec.proxy_sha256 = sha256_bytes(rec.proxy.data(), rec.proxy.size());
  rec.sdk_archive_version = kArchive3dmVersion;
  rec.flags = NARWHAL_GEOMETRY_FLAG_HAS_DISPLAY_PROXY;

  const PinnedMasterEntry pinned = pin_master_entry(key, masters, cache);
  if (pinned.early_status != NARWHAL_GEOMETRY_RECORDS_OK) {
    *early_status = pinned.early_status;
    return rec;
  }
  rec.generation = pinned.generation;
  rec.read_generation = pinned.read_generation;
  rec.expected_primary_len = pinned.expected_primary_len;
  rec.primary_sha256 = pinned.primary_sha256;
  rec.primary = pinned.primary;
  rec.wrapper = pinned.wrapper;
  rec.recipe = pinned.recipe;
  return rec;
}

inline int32_t open_frozen_records(const std::vector<FrozenRecordStorage>& storage,
                                   const std::vector<std::array<uint8_t, 16>>& filter,
                                   uint64_t* view_token,
                                   narwhal_geometry_records_refusal_v1_t* refusal) {
  std::vector<narwhal_geometry_record_input_v1_t> c_inputs;
  c_inputs.reserve(storage.size());
  for (const auto& s : storage) {
    narwhal_geometry_record_input_v1_t item{};
    item.abi_version = NARWHAL_GEOMETRY_RECORDS_ABI_VERSION;
    item.record_size = sizeof(narwhal_geometry_record_input_v1_t);
    item.repr_kind = s.repr_kind;
    item.flags = s.flags;
    std::memcpy(item.uuid, s.uuid.data(), 16);
    std::memcpy(item.master_uuid, s.master_uuid.data(), 16);
    item.sdk_archive_version = s.sdk_archive_version;
    item.reserved = 0;
    item.generation = s.generation;
    item.read_generation = s.read_generation;
    item.expected_primary_len = s.expected_primary_len;
    item.primary_ptr = s.primary.empty() ? nullptr : s.primary.data();
    item.primary_len = s.primary.size();
    std::memcpy(item.primary_sha256, s.primary_sha256.data(), 32);
    item.key_ptr = s.key.empty() ? nullptr : reinterpret_cast<const uint8_t*>(s.key.data());
    item.key_len = s.key.size();
    item.wrapper_ptr =
        s.wrapper.empty() ? nullptr : reinterpret_cast<const uint8_t*>(s.wrapper.data());
    item.wrapper_len = s.wrapper.size();
    item.recipe_ptr =
        s.recipe.empty() ? nullptr : reinterpret_cast<const uint8_t*>(s.recipe.data());
    item.recipe_len = s.recipe.size();
    item.proxy_ptr = s.proxy.empty() ? nullptr : s.proxy.data();
    item.proxy_len = s.proxy.size();
    std::memcpy(item.proxy_sha256, s.proxy_sha256.data(), 32);
    c_inputs.push_back(item);
  }

  std::vector<uint8_t> filter_flat;
  if (!filter.empty()) {
    filter_flat.reserve(filter.size() * 16);
    for (const auto& id : filter) {
      filter_flat.insert(filter_flat.end(), id.begin(), id.end());
    }
  }

  narwhal_geometry_records_open_request_v1_t req{};
  req.abi_version = NARWHAL_GEOMETRY_RECORDS_ABI_VERSION;
  req.record_size = sizeof(narwhal_geometry_records_open_request_v1_t);
  req.flags = 0;
  req.reserved = 0;
  req.record_count = c_inputs.size();
  req.records = c_inputs.empty() ? nullptr : c_inputs.data();
  req.filter_count = filter.size();
  req.filter_byte_len = filter_flat.size();
  req.filter_uuids = filter_flat.empty() ? nullptr : filter_flat.data();

  return narwhal_geometry_records_open_v1(&req, view_token, refusal);
}

inline int32_t open_from_model(const ONX_Model& model, const MasterStoreReaders& masters,
                               const std::vector<std::array<uint8_t, 16>>& filter,
                               uint64_t* view_token,
                               narwhal_geometry_records_refusal_v1_t* refusal) {
  struct ModelRowRef {
    std::array<uint8_t, 16> uuid;
    const ON_Geometry* geometry = nullptr;
    const ON_3dmObjectAttributes* attributes = nullptr;
  };
  const std::array<uint8_t, 16> nil_uuid{};
  std::vector<ModelRowRef> all_rows;
  std::map<std::array<uint8_t, 16>, size_t> by_uuid;

  ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::ModelGeometry);
  for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
       ref = it.NextComponentReference()) {
    if (all_rows.size() >= kMaxRecords) {
      set_refusal(refusal, NARWHAL_GEOMETRY_RECORDS_LIMIT, nil_uuid,
                  "model geometry count exceeds kMaxRecords");
      return NARWHAL_GEOMETRY_RECORDS_LIMIT;
    }
    const auto* comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
    if (!comp) {
      throw std::runtime_error("unexpected non-geometry component in ModelGeometry table");
    }
    const auto* geometry = comp->Geometry(nullptr);
    const auto* attributes = comp->Attributes(nullptr);
    if (!geometry || !attributes) {
      throw std::runtime_error("incomplete ModelGeometry component");
    }
    const auto id = uuid_to_bytes(attributes->m_uuid);
    if (id == nil_uuid) {
      set_refusal(refusal, NARWHAL_GEOMETRY_RECORDS_INVALID, id,
                  "model object has nil UUID");
      return NARWHAL_GEOMETRY_RECORDS_INVALID;
    }
    if (!by_uuid.emplace(id, all_rows.size()).second) {
      set_refusal(refusal, NARWHAL_GEOMETRY_RECORDS_INVALID, id,
                  "model contains duplicate object UUID");
      return NARWHAL_GEOMETRY_RECORDS_INVALID;
    }
    all_rows.push_back(ModelRowRef{id, geometry, attributes});
  }

  std::vector<size_t> selected_indices;
  if (filter.empty()) {
    selected_indices.reserve(all_rows.size());
    for (size_t i = 0; i < all_rows.size(); ++i) {
      selected_indices.push_back(i);
    }
  } else {
    if (filter.size() > kMaxRecords) {
      set_refusal(refusal, NARWHAL_GEOMETRY_RECORDS_LIMIT, nil_uuid,
                  "filter UUID count exceeds kMaxRecords");
      return NARWHAL_GEOMETRY_RECORDS_LIMIT;
    }
    std::set<std::array<uint8_t, 16>> seen_filter;
    selected_indices.reserve(filter.size());
    for (const auto& id : filter) {
      if (id == nil_uuid) {
        set_refusal(refusal, NARWHAL_GEOMETRY_RECORDS_INVALID, id,
                    "filter contains nil UUID");
        return NARWHAL_GEOMETRY_RECORDS_INVALID;
      }
      if (!seen_filter.insert(id).second) {
        set_refusal(refusal, NARWHAL_GEOMETRY_RECORDS_INVALID, id,
                    "filter contains duplicate UUID");
        return NARWHAL_GEOMETRY_RECORDS_INVALID;
      }
      const auto found = by_uuid.find(id);
      if (found == by_uuid.end()) {
        set_refusal(refusal, NARWHAL_GEOMETRY_RECORDS_ABSENT, id,
                    "unknown object UUID in filter");
        return NARWHAL_GEOMETRY_RECORDS_ABSENT;
      }
      selected_indices.push_back(found->second);
    }
  }

  std::vector<FrozenRecordStorage> frozen;
  frozen.reserve(selected_indices.size());
  std::map<std::string, PinnedMasterEntry> master_cache;
  size_t cumulative_view_bytes = 0;

  for (size_t idx : selected_indices) {
    const auto& row = all_rows[idx];
    int32_t early_status = NARWHAL_GEOMETRY_RECORDS_OK;
    FrozenRecordStorage rec =
        freeze_from_model_row(*row.geometry, *row.attributes, masters, master_cache, &early_status);
    if (early_status != NARWHAL_GEOMETRY_RECORDS_OK) {
      set_refusal(refusal, early_status, rec.uuid,
                  "OCCT_MASTER payload exceeds maximum per-record bound");
      return early_status;
    }
    const size_t rec_bytes = NARWHAL_GEOMETRY_RECORDS_PAGE_RECORD_HEADER_SIZE +
                             rec.primary.size() + rec.key.size() + rec.wrapper.size() +
                             rec.recipe.size() + rec.proxy.size();
    if (rec_bytes > kMaxViewBytes || cumulative_view_bytes > kMaxViewBytes - rec_bytes) {
      set_refusal(refusal, NARWHAL_GEOMETRY_RECORDS_LIMIT, rec.uuid,
                  "view total byte limit exceeded while freezing selected records");
      return NARWHAL_GEOMETRY_RECORDS_LIMIT;
    }
    cumulative_view_bytes += rec_bytes;
    frozen.push_back(std::move(rec));
  }

  return open_frozen_records(frozen, {}, view_token, refusal);
}

struct ParsedPageRecord {
  uint32_t repr_kind = 0;
  uint32_t flags = 0;
  std::array<uint8_t, 16> uuid{};
  uint32_t primary_span_tag = 0;
  uint32_t proxy_span_tag = 0;
  uint32_t sdk_archive_version = 0;
  uint64_t generation = 0;
  std::vector<uint8_t> primary;
  std::array<uint8_t, 32> primary_sha256{};
  std::string key;
  std::string wrapper;
  std::string recipe;
  std::vector<uint8_t> proxy;
  std::array<uint8_t, 32> proxy_sha256{};
};

inline std::vector<ParsedPageRecord> decode_page(const uint8_t* page, size_t page_len,
                                                 uint64_t expected_token) {
  if (!page || page_len < NARWHAL_GEOMETRY_RECORDS_PAGE_HEADER_SIZE) {
    throw std::runtime_error("truncated page header");
  }
  const uint32_t abi = read_u32_le(page + 0);
  const uint32_t hdr_size = read_u32_le(page + 4);
  const uint64_t token = read_u64_le(page + 8);
  const uint64_t total_bytes = read_u64_le(page + 24);
  const uint32_t count = read_u32_le(page + 32);
  if (abi != NARWHAL_GEOMETRY_RECORDS_ABI_VERSION ||
      hdr_size != NARWHAL_GEOMETRY_RECORDS_PAGE_HEADER_SIZE || token != expected_token ||
      total_bytes != page_len) {
    throw std::runtime_error("invalid page header metadata");
  }
  std::vector<ParsedPageRecord> out;
  out.reserve(count);
  size_t at = hdr_size;
  for (uint32_t i = 0; i < count; ++i) {
    if (page_len - at < NARWHAL_GEOMETRY_RECORDS_PAGE_RECORD_HEADER_SIZE) {
      throw std::runtime_error("truncated page record header");
    }
    const uint8_t* rec = page + at;
    const uint32_t rec_abi = read_u32_le(rec + 0);
    const uint32_t rec_size = read_u32_le(rec + 4);
    if (rec_abi != NARWHAL_GEOMETRY_RECORDS_ABI_VERSION ||
        rec_size < NARWHAL_GEOMETRY_RECORDS_PAGE_RECORD_HEADER_SIZE ||
        rec_size > page_len - at) {
      throw std::runtime_error("invalid page record size");
    }
    ParsedPageRecord parsed;
    parsed.repr_kind = read_u32_le(rec + 8);
    parsed.flags = read_u32_le(rec + 12);
    std::memcpy(parsed.uuid.data(), rec + 16, 16);
    parsed.primary_span_tag = read_u32_le(rec + 32);
    parsed.proxy_span_tag = read_u32_le(rec + 36);
    parsed.sdk_archive_version = read_u32_le(rec + 40);
    parsed.generation = read_u64_le(rec + 48);
    const uint64_t primary_len = read_u64_le(rec + 56);
    const uint64_t key_len = read_u64_le(rec + 64);
    const uint64_t wrapper_len = read_u64_le(rec + 72);
    const uint64_t recipe_len = read_u64_le(rec + 80);
    const uint64_t proxy_len = read_u64_le(rec + 88);
    std::memcpy(parsed.primary_sha256.data(), rec + 96, 32);
    std::memcpy(parsed.proxy_sha256.data(), rec + 128, 32);

    const uint64_t span_sum = primary_len + key_len + wrapper_len + recipe_len + proxy_len;
    if (span_sum != rec_size - NARWHAL_GEOMETRY_RECORDS_PAGE_RECORD_HEADER_SIZE) {
      throw std::runtime_error("page record span length mismatch");
    }
    size_t body = NARWHAL_GEOMETRY_RECORDS_PAGE_RECORD_HEADER_SIZE;
    parsed.primary.assign(rec + body, rec + body + static_cast<size_t>(primary_len));
    body += static_cast<size_t>(primary_len);
    parsed.key.assign(reinterpret_cast<const char*>(rec + body), static_cast<size_t>(key_len));
    body += static_cast<size_t>(key_len);
    parsed.wrapper.assign(reinterpret_cast<const char*>(rec + body),
                          static_cast<size_t>(wrapper_len));
    body += static_cast<size_t>(wrapper_len);
    parsed.recipe.assign(reinterpret_cast<const char*>(rec + body),
                         static_cast<size_t>(recipe_len));
    body += static_cast<size_t>(recipe_len);
    parsed.proxy.assign(rec + body, rec + body + static_cast<size_t>(proxy_len));
    out.push_back(std::move(parsed));
    at += rec_size;
  }
  if (at != page_len) {
    throw std::runtime_error("trailing bytes in page buffer");
  }
  return out;
}

}  // namespace narwhal::geometry_records_sdk

namespace {

const uint8_t kSyntheticCylinderBinTools[] =
    "DBRep_DrawableShape\nCASCADE_BREP_V1\nCYLINDER_R2_H5_EXACT_ANALYTIC\n";
constexpr size_t kSyntheticCylinderBinToolsLen = sizeof(kSyntheticCylinderBinTools) - 1;
constexpr const char* kTestMasterKey = "m-11111111-1111-1111-1111-111111111111";
constexpr const char* kTestMasterWrapper = "TopoDS_Solid";
constexpr const char* kTestMasterRecipe = R"({"kind":"cylinder","radius":2.0,"height":5.0})";
constexpr uint64_t kTestMasterGeneration = 7;

int32_t fixture_master_info(const uint8_t* key, size_t key_len, uint64_t* generation,
                            uint64_t* data_len, uint8_t* sha256_out, uint8_t* has_recipe) {
  if (!key || !generation || !data_len || !sha256_out || !has_recipe) {
    return NARWHAL_GEOMETRY_RECORDS_INVALID;
  }
  const std::string want(kTestMasterKey);
  if (key_len != want.size() || std::memcmp(key, want.data(), key_len) != 0) {
    *generation = 0;
    return NARWHAL_GEOMETRY_RECORDS_ABSENT;
  }
  *generation = kTestMasterGeneration;
  *data_len = kSyntheticCylinderBinToolsLen;
  nwm_sha256(kSyntheticCylinderBinTools, kSyntheticCylinderBinToolsLen, sha256_out);
  *has_recipe = 1;
  return NARWHAL_GEOMETRY_RECORDS_OK;
}

int64_t fixture_master_read(const uint8_t* key, size_t key_len, uint32_t part,
                            uint64_t expected_generation, uint8_t* output, size_t capacity) {
  const std::string want(kTestMasterKey);
  if (!key || key_len != want.size() || std::memcmp(key, want.data(), key_len) != 0) {
    return -NARWHAL_GEOMETRY_RECORDS_ABSENT;
  }
  if (expected_generation != 0 && expected_generation != kTestMasterGeneration) {
    return -NARWHAL_GEOMETRY_RECORDS_GENERATION_MISMATCH;
  }
  const uint8_t* src = nullptr;
  size_t len = 0;
  if (part == 0) {
    src = kSyntheticCylinderBinTools;
    len = kSyntheticCylinderBinToolsLen;
  } else if (part == 1) {
    src = reinterpret_cast<const uint8_t*>(kTestMasterWrapper);
    len = std::strlen(kTestMasterWrapper);
  } else if (part == 2) {
    src = reinterpret_cast<const uint8_t*>(kTestMasterRecipe);
    len = std::strlen(kTestMasterRecipe);
  } else {
    return -NARWHAL_GEOMETRY_RECORDS_INVALID;
  }
  if (len <= capacity && len > 0) {
    if (!output) return -NARWHAL_GEOMETRY_RECORDS_INVALID;
    std::memcpy(output, src, len);
  }
  return static_cast<int64_t>(len);
}

struct ViewTokenGuard {
  uint64_t token = 0;
  ~ViewTokenGuard() {
    if (token != 0) {
      narwhal_geometry_records_close_v1(token);
    }
  }
  void disarm() { token = 0; }
};

}  // namespace

// Independent openNURBS SDK witness entry point (callable through PyDLL or C++
// harness without CPython initialization). Returns 0 on success or positive
// source line on failure; -1 on caught C++ exception.
#if defined(__GNUC__) || defined(__clang__)
extern "C" __attribute__((visibility("default"))) int nwm_test_geometry_records_sdk() {
#else
extern "C" int nwm_test_geometry_records_sdk() {
#endif
  using namespace narwhal::geometry_records_sdk;
  try {
    ON::Begin();

    const ON_UUID uuid_a = ON_UuidFromString("10000000-0000-0000-0000-00000000000a");
    const ON_UUID uuid_b = ON_UuidFromString("10000000-0000-0000-0000-00000000000b");
    const ON_UUID uuid_p = ON_UuidFromString("10000000-0000-0000-0000-00000000000c");

    // 1. SDK_GEOMETRY cylinder A: capped ON_BrepCylinder (3 faces: 2 planes, 1 cylinder).
    const ON_Cylinder cyl_a(ON_Circle(ON_Plane::World_xy, 2.0), 5.0);
    std::unique_ptr<ON_Brep> brep_a(ON_BrepCylinder(cyl_a, true, true));
    if (!brep_a) return __LINE__;
    const std::vector<uint8_t> archive_a = serialize_sdk_object(*brep_a);

    // 2. SDK_GEOMETRY circle B: rational degree-2 NURBS curve with 9 control points.
    const ON_Circle circle_b(ON_Plane::World_xy, 3.0);
    auto curve_b = std::make_unique<ON_NurbsCurve>();
    if (!circle_b.GetNurbForm(*curve_b)) return __LINE__;
    const std::vector<uint8_t> archive_b = serialize_sdk_object(*curve_b);

    // 3. OCCT_MASTER P display proxy: deliberately faceted ON_Mesh.
    auto proxy_p = std::make_unique<ON_Mesh>(1, 3, false, false);
    proxy_p->SetVertex(0, ON_3dPoint(0.0, 0.0, 0.0));
    proxy_p->SetVertex(1, ON_3dPoint(1.0, 0.0, 0.0));
    proxy_p->SetVertex(2, ON_3dPoint(0.0, 1.0, 0.0));
    proxy_p->SetTriangle(0, 0, 1, 2);
    proxy_p->SetUserString(L"Narwhal3D:KernelShape", L"m-11111111-1111-1111-1111-111111111111");
    const std::vector<uint8_t> proxy_p_bytes = serialize_sdk_object(*proxy_p);

    // Build an actual ONX_Model holding A, B, and P.
    ONX_Model model;
    auto add_to_model = [&model](std::unique_ptr<ON_Geometry> geom, const ON_UUID& id) -> bool {
      auto attrs = std::make_unique<ON_3dmObjectAttributes>();
      attrs->m_uuid = id;
      auto ref = model.AddManagedModelGeometryComponent(geom.get(), attrs.get());
      if (ref.IsEmpty()) return false;
      geom.release();
      attrs.release();
      return true;
    };
    if (!add_to_model(std::move(brep_a), uuid_a)) return __LINE__;
    if (!add_to_model(std::move(curve_b), uuid_b)) return __LINE__;
    if (!add_to_model(std::move(proxy_p), uuid_p)) return __LINE__;

    // First verify missing master-store payload refuses P UUID with zero partial pages.
    uint64_t refused_token = 99999;
    narwhal_geometry_records_refusal_v1_t refusal{};
    refusal.abi_version = NARWHAL_GEOMETRY_RECORDS_ABI_VERSION;
    refusal.record_size = sizeof(refusal);
    const MasterStoreReaders empty_masters{};
    const int32_t missing_rc =
        open_from_model(model, empty_masters, {}, &refused_token, &refusal);
    if (missing_rc != NARWHAL_GEOMETRY_RECORDS_ABSENT) return __LINE__;
    if (refused_token != 99999) return __LINE__;
    const auto expected_p_uuid = uuid_to_bytes(uuid_p);
    if (std::memcmp(refusal.object_uuid, expected_p_uuid.data(), 16) != 0) return __LINE__;

    // Now open with master-store readers supplying P's exact BinTools/wrapper/recipe.
    uint64_t token = 0;
    narwhal_geometry_records_refusal_v1_t ok_refusal{};
    ok_refusal.abi_version = NARWHAL_GEOMETRY_RECORDS_ABI_VERSION;
    ok_refusal.record_size = sizeof(ok_refusal);
    const MasterStoreReaders masters{&fixture_master_info, &fixture_master_read};
    if (open_from_model(model, masters, {}, &token, &ok_refusal) != NARWHAL_GEOMETRY_RECORDS_OK) {
      return __LINE__;
    }
    if (token == 0) return __LINE__;
    ViewTokenGuard token_guard{token};

    std::vector<uint8_t> page_buf(512u * 1024u);
    narwhal_geometry_records_page_info_v1_t info{};
    info.abi_version = NARWHAL_GEOMETRY_RECORDS_ABI_VERSION;
    info.record_size = sizeof(info);
    uint64_t required = 0;
    if (narwhal_geometry_records_next_v1(token, 0, page_buf.data(), page_buf.size(), &info,
                                         &required) != NARWHAL_GEOMETRY_RECORDS_OK) {
      narwhal_geometry_records_close_v1(token);
      return __LINE__;
    }
    if (info.records_written != 3 || info.remaining_records != 0) {
      narwhal_geometry_records_close_v1(token);
      return __LINE__;
    }

    const auto parsed = decode_page(page_buf.data(), static_cast<size_t>(info.bytes_written), token);
    if (parsed.size() != 3) {
      narwhal_geometry_records_close_v1(token);
      return __LINE__;
    }

    // Independent SDK reopen of cylinder A: 3 faces (2 planes, 1 cylinder).
    if (parsed[0].repr_kind != NARWHAL_GEOMETRY_REPR_SDK_GEOMETRY ||
        parsed[0].primary_span_tag != NARWHAL_GEOMETRY_SPAN_SDK_ARCHIVE ||
        parsed[0].primary != archive_a) {
      narwhal_geometry_records_close_v1(token);
      return __LINE__;
    }
    auto obj_a = reopen_sdk_object(parsed[0].primary.data(), parsed[0].primary.size(),
                                   parsed[0].sdk_archive_version);
    const auto* out_brep_a = ON_Brep::Cast(obj_a.get());
    if (!out_brep_a || out_brep_a->m_F.Count() != 3) {
      narwhal_geometry_records_close_v1(token);
      return __LINE__;
    }
    int planes = 0;
    int cylinders = 0;
    for (int f = 0; f < out_brep_a->m_F.Count(); ++f) {
      const int si = out_brep_a->m_F[f].m_si;
      if (si < 0 || si >= out_brep_a->m_S.Count() || !out_brep_a->m_S[si]) {
        narwhal_geometry_records_close_v1(token);
        return __LINE__;
      }
      if (out_brep_a->m_S[si]->IsPlanar(nullptr, 1e-6)) ++planes;
      if (out_brep_a->m_S[si]->IsCylinder(nullptr, 1e-6)) ++cylinders;
    }
    if (planes != 2 || cylinders != 1) {
      narwhal_geometry_records_close_v1(token);
      return __LINE__;
    }

    // Independent SDK reopen of circle B: rational degree 2, 9 control points.
    if (parsed[1].repr_kind != NARWHAL_GEOMETRY_REPR_SDK_GEOMETRY ||
        parsed[1].primary_span_tag != NARWHAL_GEOMETRY_SPAN_SDK_ARCHIVE ||
        parsed[1].primary != archive_b) {
      narwhal_geometry_records_close_v1(token);
      return __LINE__;
    }
    auto obj_b = reopen_sdk_object(parsed[1].primary.data(), parsed[1].primary.size(),
                                   parsed[1].sdk_archive_version);
    const auto* out_curve_b = ON_NurbsCurve::Cast(obj_b.get());
    if (!out_curve_b || out_curve_b->Degree() != 2 || !out_curve_b->IsRational() ||
        out_curve_b->CVCount() != 9) {
      narwhal_geometry_records_close_v1(token);
      return __LINE__;
    }

    // Verify OCCT_MASTER P retains exact BinTools bytes, generation, key, wrapper,
    // recipe, and keeps the faceted ON_Mesh tagged DISPLAY_PROXY.
    const auto& out_p = parsed[2];
    if (out_p.repr_kind != NARWHAL_GEOMETRY_REPR_OCCT_MASTER ||
        out_p.primary_span_tag != NARWHAL_GEOMETRY_SPAN_OCCT_BINTOOLS ||
        out_p.proxy_span_tag != NARWHAL_GEOMETRY_SPAN_DISPLAY_PROXY ||
        out_p.generation != kTestMasterGeneration ||
        out_p.key != kTestMasterKey ||
        out_p.wrapper != kTestMasterWrapper ||
        out_p.recipe != kTestMasterRecipe ||
        out_p.primary.size() != kSyntheticCylinderBinToolsLen ||
        std::memcmp(out_p.primary.data(), kSyntheticCylinderBinTools, kSyntheticCylinderBinToolsLen) != 0 ||
        out_p.proxy != proxy_p_bytes) {
      narwhal_geometry_records_close_v1(token);
      return __LINE__;
    }
    auto obj_p_proxy = reopen_sdk_object(out_p.proxy.data(), out_p.proxy.size(),
                                         out_p.sdk_archive_version);
    if (!ON_Mesh::Cast(obj_p_proxy.get())) {
      narwhal_geometry_records_close_v1(token);
      return __LINE__;
    }

    token_guard.disarm();
    if (narwhal_geometry_records_close_v1(token) != NARWHAL_GEOMETRY_RECORDS_OK) return __LINE__;
    if (narwhal_geometry_records_close_v1(token) != NARWHAL_GEOMETRY_RECORDS_ABSENT) return __LINE__;
    return 0;
  } catch (const std::exception&) {
    return -1;
  } catch (...) {
    return -2;
  }
}
