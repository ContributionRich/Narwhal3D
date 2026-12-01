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
#define NH_CLOSED 7
#define NH_TASK_LIMIT 64u
#define NH_TASK_QUEUED 1u
#define NH_TASK_RUNNING 2u
#define NH_TASK_COMPLETED 3u
#define NH_TASK_CANCELLED 4u
typedef struct { uint32_t slot, generation; } NhSessionHandle;
typedef struct { uint32_t slot, generation; } NhObjectHandle;
typedef struct { uint32_t slot, generation; } NhCallbackHandle;
typedef struct { uint32_t slot, generation; } NhTaskHandle;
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
/* Additive ABI-1 scheduling API. Events are copied; callbacks are selected when
 * executed. Completion means callbacks returned, not a successful document edit.
 * Capacity includes terminal receipts until release. Cancellation is idempotent
 * for cancelled tasks; running returns BUSY, completed returns CLOSED.
 * Object invalidation cancels its queued tasks. Session destruction drops receipts.
 * No callbacks run under registry locks. Host must enforce owning-thread pumping.
 * Pump bounds event count (1..64), NOT callback duration; it cannot preempt code.
 * Tasks submitted during a pump wait for a later pump. Never wait/spin in callbacks.
 * Successful close cancels queued work and permanently rejects new submissions;
 * BUSY leaves it unchanged. Close does not disable synchronous nh_dispatch.
 * Stop producers and unregister/destroy before freeing callback code/userdata. */
typedef struct { int32_t status; NhTaskHandle handle; } NhTaskResult;
typedef struct { int32_t status; uint32_t state; } NhTaskReceipt;
typedef struct { int32_t status; uint32_t completed; } NhPumpResult;
NhTaskResult nh_task_submit(NhSessionHandle session, NhEvent event);
NhTaskReceipt nh_task_poll(NhSessionHandle session, NhTaskHandle task);
int32_t nh_task_cancel(NhSessionHandle session, NhTaskHandle task);
int32_t nh_task_release(NhSessionHandle session, NhTaskHandle task);
int32_t nh_tasks_close(NhSessionHandle session);
NhPumpResult nh_tasks_pump(NhSessionHandle session, uint32_t budget);
#ifdef __cplusplus
}
#endif
#endif
