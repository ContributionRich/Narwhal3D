#ifndef NARWHAL_HOST_CORE_H
#define NARWHAL_HOST_CORE_H
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
#define NH_ABI_VERSION 1u
#define NH_OK 0
#define NH_MALFORMED 1
#define NH_VERSION_MISMATCH 2
#define NH_CAPACITY 3
#define NH_STALE 4
#define NH_BUSY 5
#define NH_FAILED 6
typedef struct { uint32_t slot, generation; } NhSessionHandle;
typedef struct { uint32_t slot, generation; } NhObjectHandle;
typedef struct { uint32_t slot, generation; } NhCallbackHandle;
typedef struct { uint32_t version, size; uint64_t reserved; } NhConfig;
typedef struct {
    uint32_t version, size;
    NhObjectHandle object;
    uint32_t kind, reserved;
    uint64_t payload;
} NhEvent;
typedef void (*NhCallback)(uintptr_t userdata, NhEvent event);
typedef struct { int32_t status; NhSessionHandle handle; } NhSessionResult;
typedef struct { int32_t status; NhObjectHandle handle; } NhObjectResult;
typedef struct { int32_t status; NhCallbackHandle handle; } NhCallbackResult;
NhSessionResult nh_session_create(NhConfig config);
int32_t nh_session_destroy(NhSessionHandle session);
NhObjectResult nh_object_create(NhSessionHandle session);
int32_t nh_object_invalidate(NhSessionHandle session, NhObjectHandle object);
/* Code/userdata live until unregister/destroy returns NH_OK. Never unwind.
 * NH_BUSY does NOT authorize freeing anything. No dynamic unload support.
 * Host callbacks execute without the registry lock. Dispatch and mutations on
 * the active session return NH_BUSY; other-session reentry is supported.
 * Different sessions may invoke callbacks concurrently; synchronize shared data. */
NhCallbackResult nh_callback_register(NhSessionHandle session, NhCallback callback, uintptr_t userdata);
int32_t nh_callback_unregister(NhSessionHandle session, NhCallbackHandle callback);
int32_t nh_dispatch(NhSessionHandle session, NhEvent event);
#ifdef __cplusplus
}
#endif
#endif
