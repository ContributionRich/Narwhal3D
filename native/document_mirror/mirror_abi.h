#pragma once
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct NwmBuffer { unsigned char* ptr; size_t len; } NwmBuffer;
typedef struct { uint32_t size, version; const unsigned char* data; size_t len; } NwmReadRequest;
uint32_t nwm_reader_abi_version(void);
int32_t nwm_read_v1(const NwmReadRequest*, NwmBuffer* out);
// Release each successful Rust-owned buffer exactly once in the same library.
void nwm_free(NwmBuffer);
#ifdef __cplusplus
}
#endif
