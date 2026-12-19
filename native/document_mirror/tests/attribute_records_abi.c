/* SPDX-License-Identifier: GPL-3.0-or-later */
/* Native C11 caller witness for narwhal_attribute_records.h (#674). */

#include "narwhal_attribute_records.h"

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#if defined(_MSC_VER) && !defined(__cplusplus)
#define STATIC_ASSERT(cond, msg) static_assert(cond, msg)
#include <assert.h>
#else
#define STATIC_ASSERT(cond, msg) _Static_assert(cond, msg)
#endif

STATIC_ASSERT(sizeof(narwhal_attribute_records_open_request_v1_t) == 32,
              "open request size");
STATIC_ASSERT(offsetof(narwhal_attribute_records_open_request_v1_t, abi_version) == 0,
              "open abi_version offset");
STATIC_ASSERT(offsetof(narwhal_attribute_records_open_request_v1_t, record_size) == 4,
              "open record_size offset");
STATIC_ASSERT(offsetof(narwhal_attribute_records_open_request_v1_t, flags) == 8,
              "open flags offset");
STATIC_ASSERT(offsetof(narwhal_attribute_records_open_request_v1_t, batch) == 16,
              "open batch offset");
STATIC_ASSERT(offsetof(narwhal_attribute_records_open_request_v1_t, batch_len) == 24,
              "open batch_len offset");

STATIC_ASSERT(sizeof(narwhal_attribute_records_next_request_v1_t) == 40,
              "next request size");
STATIC_ASSERT(offsetof(narwhal_attribute_records_next_request_v1_t, abi_version) == 0,
              "next abi_version offset");
STATIC_ASSERT(offsetof(narwhal_attribute_records_next_request_v1_t, record_size) == 4,
              "next record_size offset");
STATIC_ASSERT(offsetof(narwhal_attribute_records_next_request_v1_t, cursor_token) == 8,
              "next cursor_token offset");
STATIC_ASSERT(offsetof(narwhal_attribute_records_next_request_v1_t, max_records) == 16,
              "next max_records offset");
STATIC_ASSERT(offsetof(narwhal_attribute_records_next_request_v1_t, flags) == 20,
              "next flags offset");
STATIC_ASSERT(offsetof(narwhal_attribute_records_next_request_v1_t, output) == 24,
              "next output offset");
STATIC_ASSERT(offsetof(narwhal_attribute_records_next_request_v1_t, capacity) == 32,
              "next capacity offset");

#define CHECK(c)                                                               \
  do {                                                                         \
    if (!(c)) {                                                                \
      fprintf(stderr, "FAILED %s:%d %s\n", __FILE__, __LINE__, #c);            \
      return 1;                                                                \
    }                                                                          \
  } while (0)

static void put_u32(uint8_t *dst, uint32_t v) {
  dst[0] = (uint8_t)(v);
  dst[1] = (uint8_t)(v >> 8);
  dst[2] = (uint8_t)(v >> 16);
  dst[3] = (uint8_t)(v >> 24);
}

static void put_u64(uint8_t *dst, uint64_t v) {
  for (int i = 0; i < 8; ++i) dst[i] = (uint8_t)(v >> (8 * i));
}

static void put_f64(uint8_t *dst, double v) {
  uint64_t bits = 0;
  memcpy(&bits, &v, sizeof(bits));
  put_u64(dst, bits);
}

static uint32_t get_u32(const uint8_t *src) {
  return (uint32_t)src[0] | ((uint32_t)src[1] << 8) |
         ((uint32_t)src[2] << 16) | ((uint32_t)src[3] << 24);
}

static uint64_t get_u64(const uint8_t *src) {
  uint64_t v = 0;
  for (int i = 0; i < 8; ++i) v |= ((uint64_t)src[i]) << (8 * i);
  return v;
}

static double get_f64(const uint8_t *src) {
  uint64_t bits = get_u64(src);
  double v = 0.0;
  memcpy(&v, &bits, sizeof(v));
  return v;
}

int main(void) {
  CHECK(narwhal_attribute_records_abi() == NARWHAL_ATTRIBUTE_RECORDS_ABI_VERSION);

  /* Build two-record literal batch [A, B]:
   *   A: name "z", layer 2, RGB(1,2,3), width 0.25, groups [1,3]
   *   B: blank name "", layer 0 */
  static const uint8_t uuid_a[16] = {
      0xAA, 0xAA, 0xAA, 0xAA, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1};
  static const uint8_t uuid_b[16] = {
      0xBB, 0xBB, 0xBB, 0xBB, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2};
  static const uint8_t layer2[16] = {
      0x22, 0x22, 0x22, 0x22, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2};
  static const uint8_t arch_a[] = "C_ABI_ARCHIVE_A";
  static const uint8_t arch_b[] = "C_ABI_ARCHIVE_B";

  const uint32_t rec_a_size = 104u + 1u + 8u + (uint32_t)(sizeof(arch_a) - 1u);
  const uint32_t rec_b_size = 104u + 0u + 0u + (uint32_t)(sizeof(arch_b) - 1u);

  uint8_t batch[512];
  memset(batch, 0, sizeof(batch));
  memcpy(batch, "NWARB01\0", 8);
  put_u32(batch + 8, 1u);
  put_u32(batch + 12, 24u);
  put_u32(batch + 16, 2u);
  put_u32(batch + 20, 0u);

  uint8_t *ra = batch + 24;
  put_u32(ra + 0, 1u);
  put_u32(ra + 4, rec_a_size);
  memcpy(ra + 8, uuid_a, 16);
  put_u64(ra + 24, 0u);
  memcpy(ra + 32, layer2, 16);
  put_u32(ra + 48, 2u);
  put_u32(ra + 52, 5u);
  put_u32(ra + 56, 4u);
  put_u32(ra + 60, 0u);
  ra[64] = 1; ra[65] = 2; ra[66] = 3; ra[67] = 255;
  ra[68] = 0; ra[69] = 0; ra[70] = 0; ra[71] = 255;
  put_f64(ra + 72, 0.25);
  ra[80] = 1; ra[81] = 1; ra[82] = 1; ra[83] = 0; ra[84] = 1;
  ra[85] = 0; ra[86] = 1; ra[87] = 0;
  put_u32(ra + 88, 1u);
  put_u32(ra + 92, 2u);
  put_u32(ra + 96, (uint32_t)(sizeof(arch_a) - 1u));
  put_u32(ra + 100, 0u);
  ra[104] = 'z';
  put_u32(ra + 105, 1u);
  put_u32(ra + 109, 3u);
  memcpy(ra + 113, arch_a, sizeof(arch_a) - 1u);

  uint8_t *rb = ra + rec_a_size;
  put_u32(rb + 0, 1u);
  put_u32(rb + 4, rec_b_size);
  memcpy(rb + 8, uuid_b, 16);
  put_u64(rb + 24, 1u);
  put_u32(rb + 48, 0u);
  put_u32(rb + 52, 0xFFFFFFFFu);
  put_u32(rb + 56, 0xFFFFFFFFu);
  put_f64(rb + 72, 0.0);
  rb[86] = 1;
  put_u32(rb + 88, 0u);
  put_u32(rb + 92, 0u);
  put_u32(rb + 96, (uint32_t)(sizeof(arch_b) - 1u));
  memcpy(rb + 104, arch_b, sizeof(arch_b) - 1u);

  const size_t batch_len = 24u + rec_a_size + rec_b_size;

  narwhal_attribute_records_open_request_v1_t open_req;
  memset(&open_req, 0, sizeof(open_req));
  open_req.abi_version = NARWHAL_ATTRIBUTE_RECORDS_ABI_VERSION;
  open_req.record_size = (uint32_t)sizeof(open_req);
  open_req.batch = batch;
  open_req.batch_len = batch_len;

  uint64_t token = 0;
  CHECK(narwhal_attribute_records_open_v1(&open_req, &token) == NARWHAL_ATTR_OK);
  CHECK(token != 0);

  /* Query required bytes with NULL/0 -> CAPACITY, cursor unadvanced. */
  narwhal_attribute_records_next_request_v1_t next_req;
  memset(&next_req, 0, sizeof(next_req));
  next_req.abi_version = NARWHAL_ATTRIBUTE_RECORDS_ABI_VERSION;
  next_req.record_size = (uint32_t)sizeof(next_req);
  next_req.cursor_token = token;
  next_req.max_records = 1u;

  uint64_t required = 0;
  CHECK(narwhal_attribute_records_next_v1(&next_req, &required) == NARWHAL_ATTR_CAPACITY);
  CHECK(required == 48u + rec_a_size);

  /* Short capacity leaves sentinel bytes untouched. */
  uint8_t short_buf[64];
  memset(short_buf, 0xCC, sizeof(short_buf));
  next_req.output = short_buf;
  next_req.capacity = sizeof(short_buf);
  uint64_t short_req = 0;
  CHECK(narwhal_attribute_records_next_v1(&next_req, &short_req) == NARWHAL_ATTR_CAPACITY);
  CHECK(short_req == required);
  for (size_t i = 0; i < sizeof(short_buf); ++i) CHECK(short_buf[i] == 0xCC);

  /* Exact read for page 0 (A). */
  uint8_t page[512];
  next_req.output = page;
  next_req.capacity = sizeof(page);
  uint64_t written = 0;
  CHECK(narwhal_attribute_records_next_v1(&next_req, &written) == NARWHAL_ATTR_OK);
  CHECK(written == required);
  CHECK(get_u32(page + 0) == 1u && get_u32(page + 4) == 48u);
  CHECK(get_u32(page + 32) == 1u && get_u32(page + 36) == 1u);
  CHECK(memcmp(page + 48 + 8, uuid_a, 16) == 0);
  CHECK(get_u32(page + 48 + 48) == 2u);
  CHECK(page[48 + 64] == 1 && page[48 + 65] == 2 && page[48 + 66] == 3);
  CHECK(get_f64(page + 48 + 72) == 0.25);
  CHECK(get_u32(page + 48 + 88) == 1u && page[48 + 104] == 'z');
  CHECK(get_u32(page + 48 + 92) == 2u && get_u32(page + 48 + 105) == 1u && get_u32(page + 48 + 109) == 3u);

  /* Page 1 (B). */
  written = 0;
  CHECK(narwhal_attribute_records_next_v1(&next_req, &written) == NARWHAL_ATTR_OK);
  CHECK(written == 48u + rec_b_size);
  CHECK(get_u32(page + 32) == 1u && get_u32(page + 36) == 0u);
  CHECK(memcmp(page + 48 + 8, uuid_b, 16) == 0);
  CHECK(get_u32(page + 48 + 88) == 0u);

  /* Close and verify stale-next + unsupported version refusal. */
  CHECK(narwhal_attribute_records_close_v1(token) == NARWHAL_ATTR_OK);
  CHECK(narwhal_attribute_records_close_v1(token) == NARWHAL_ATTR_ABSENT);
  CHECK(narwhal_attribute_records_next_v1(&next_req, &written) == NARWHAL_ATTR_STALE);

  next_req.abi_version = 2u;
  CHECK(narwhal_attribute_records_next_v1(&next_req, &written) == NARWHAL_ATTR_UNSUPPORTED_VERSION);

  return 0;
}
