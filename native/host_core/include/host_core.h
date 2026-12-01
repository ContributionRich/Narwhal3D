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
/* Typed scopes share the 64-object/session registry, not host addresses. Window
 * handles belong to one document scope; document invalidation atomically removes
 * its windows. They are rejected by generic event/object APIs, even if cast.
 * Requests coalesce per window and may be published by workers. Only the owning
 * host thread dispatches. Success acknowledges notifier acceptance, NOT rendering.
 * Failed hooks retain the request. Requests accepted with NH_OK during delivery
 * survive the hook; NH_BUSY means the producer must retain/retry its intent.
 * Callback is synchronous, never unwinds, and runs outside registry locks under
 * the same in-flight fence. Close also discards pending redraws/rejects requests.
 * The document scope is a lifetime token, not document/geometry/Undo authority. */
typedef struct { uint32_t slot, generation; } NhDocumentHandle;
typedef struct { uint32_t slot, generation; } NhWindowHandle;
typedef struct { int32_t status; NhDocumentHandle handle; } NhDocumentResult;
typedef struct { int32_t status; NhWindowHandle handle; } NhWindowResult;
typedef struct { int32_t status; uint32_t delivered; } NhRedrawResult;
typedef int32_t (*NhRedrawCallback)(uintptr_t userdata, NhWindowHandle window);
NhDocumentResult nh_document_create(NhSessionHandle session);
NhWindowResult nh_window_create(NhSessionHandle session, NhDocumentHandle document);
int32_t nh_document_invalidate(NhSessionHandle session, NhDocumentHandle document);
int32_t nh_window_invalidate(NhSessionHandle session, NhWindowHandle window);
int32_t nh_redraw_request(NhSessionHandle session, NhWindowHandle window);
NhRedrawResult nh_redraw_dispatch(NhSessionHandle session, NhWindowHandle window,
                                 NhRedrawCallback callback, uintptr_t userdata);
#ifdef __cplusplus
}
#endif
#endif
