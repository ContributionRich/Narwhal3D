#pragma once
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
// Owned by Rust. Release exactly once with nwo_free_v1; never use a foreign allocator.
typedef struct { unsigned char* ptr; size_t len; } NwoBuffer;
typedef struct {
    uint32_t size, version, kind, milliseconds;
    const void* data;
    size_t len;
    int (*cancel)(void*);
    void* cancel_context;
} NwoRequest;
uint32_t nwo_abi_version(void);
int32_t nwo_observe_v1(const NwoRequest*, NwoBuffer*);
// Version-2 runtime-hash table, borrowed synchronously. Every function is required.
// Caller pins table and callback code for the complete call; no pointer is retained.
typedef struct {
    uint32_t size, version;
    uint32_t (*abi)(void);
    int32_t (*file)(uintptr_t, uint64_t, unsigned char*, size_t);
    int32_t (*bytes)(const unsigned char*, uint64_t, unsigned char*, size_t);
} NwoHashProvider;
// Null provider selects Rust hashing; wrong size/version/callbacks return -2.
int32_t nwo_observe_with_hash_v1(const NwoRequest*, const NwoHashProvider*, NwoBuffer*);
void nwo_free_v1(NwoBuffer);
// Borrowed thread-local SDK refusal, valid until the next SDK observation.
const char* nwo_last_error_v1(void);
#ifdef __cplusplus
}
#endif
