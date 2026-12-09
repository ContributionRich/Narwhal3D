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
/* Additive ABI-1 input-event service. The host normalizes its events; the core
 * validates them and owns focus, capture and handler-chain routing. Text is the
 * event's UTF-8: empty or exactly one non-control scalar, KEY press/repeat only,
 * zero padding. Code 0 means "no normalized code"; the event is still delivered and
 * host_code is an uninterpreted diagnostic. Producers send flags == 0; delivered
 * copies carry FOCUSED/CAPTURED. Captures for the event's window are offered it
 * first (newest first), then other callbacks in slot order, until one returns
 * HANDLED. An invalid callback return stops delivery: status FAILED, handled 0.
 * Window/document invalidation and callback unregistration end captures. Close
 * rejects dispatch/capture with NH_CLOSED. Same fence/BUSY rules as nh_dispatch. */
#define NH_INPUT_KEY 1u
#define NH_INPUT_BUTTON 2u
#define NH_INPUT_MOTION 3u
#define NH_INPUT_WHEEL 4u
#define NH_INPUT_FOCUS 5u
#define NH_INPUT_NONE 0u
#define NH_INPUT_PRESS 1u
#define NH_INPUT_RELEASE 2u
#define NH_INPUT_REPEAT 3u
#define NH_INPUT_DOUBLE 4u
#define NH_MOD_SHIFT 1u
#define NH_MOD_CTRL 2u
#define NH_MOD_ALT 4u
#define NH_MOD_META 8u
#define NH_MOD_HYPER 16u
#define NH_INPUT_FLAG_FOCUSED 1u
#define NH_INPUT_FLAG_CAPTURED 2u
#define NH_INPUT_PASS 0u
#define NH_INPUT_HANDLED 1u
#define NH_KEY_UNMAPPED 0u
#define NH_KEY_ESCAPE 0x100u
#define NH_KEY_ENTER 0x101u
#define NH_KEY_TAB 0x102u
#define NH_KEY_BACKSPACE 0x103u
#define NH_KEY_DELETE 0x104u
#define NH_KEY_INSERT 0x105u
#define NH_KEY_HOME 0x106u
#define NH_KEY_END 0x107u
#define NH_KEY_PAGE_UP 0x108u
#define NH_KEY_PAGE_DOWN 0x109u
#define NH_KEY_LEFT 0x10Au
#define NH_KEY_RIGHT 0x10Bu
#define NH_KEY_UP 0x10Cu
#define NH_KEY_DOWN 0x10Du
#define NH_KEY_F1 0x110u
#define NH_KEY_F24 0x127u
#define NH_KEY_MODIFIER_FIRST 0x130u
#define NH_KEY_PAD_FIRST 0x140u
#define NH_INPUT_TEXT_BYTES 8u
#define NH_INPUT_CAPTURE_DEPTH 8u
typedef struct {
    uint32_t version, size;
    NhWindowHandle window;
    uint32_t kind, value, code, host_code, modifiers, flags;
    int32_t x, y;
    uint32_t text_len;
    uint8_t text[NH_INPUT_TEXT_BYTES];
    uint32_t reserved;
} NhInputEvent;
typedef struct { int32_t status; uint32_t handled, delivered; } NhInputResult;
typedef uint32_t (*NhInputCallback)(uintptr_t userdata, NhInputEvent event);
NhCallbackResult nh_input_register(NhSessionHandle session, NhInputCallback callback,
                                   uintptr_t userdata);
int32_t nh_input_unregister(NhSessionHandle session, NhCallbackHandle callback);
int32_t nh_input_capture(NhSessionHandle session, NhWindowHandle window,
                         NhCallbackHandle callback);
int32_t nh_input_release(NhSessionHandle session, NhWindowHandle window,
                         NhCallbackHandle callback);
NhInputResult nh_input_dispatch(NhSessionHandle session, NhInputEvent event);
/* Native startup profile (#218 A6): applied by the runtime before any Python runs. */
#define NH_STARTUP_SESSION_ONLY_PREFERENCES 1u
#define NH_STARTUP_NO_SPLASH 2u
#define NH_STARTUP_EMPTY_SCENE 4u
#define NH_STARTUP_SCENE_UNITS 8u
#define NH_STARTUP_STEPS_ALL 15u
#define NH_STARTUP_UNIT_SYSTEM_METRIC 1u
#define NH_STARTUP_INCOMPLETE 8
#define NH_STARTUP_MARKER_CAPACITY 32u
typedef struct {
    uint32_t version, size;
    uint32_t steps, unit_system;
    const char *length_unit;
    const char *marker_name;
} NhStartupProfile;
typedef struct {
    uint32_t version, size;
    uint32_t applied, objects_remaining;
    uint32_t scenes, scenes_in_profile_units;
    uint64_t reserved;
} NhStartupReport;
int32_t nh_startup_profile(NhStartupProfile *profile);
int32_t nh_startup_commit(const NhStartupReport *report, uint64_t pid, char *marker,
                          size_t capacity);
/* Scene publication (blocker A5): DISPLAY data only, never document geometry.
 * A display mesh is welded positions, triangles and the vertex pairs on the solid's
 * real edges. Names are NUL-terminated UTF-8 of 1..NH_SCENE_NAME_MAX bytes; flags and
 * reserved are zero. The core checks a request (nh_scene_display_mesh_check) before the
 * host touches any Blender data; the host's nh_scene_publish_display_mesh builds the
 * mesh with the runtime's own mesh operators, creates the mesh and object datablocks and
 * links the object to the named scene's collection -- all or nothing -- and reports the
 * names the runtime chose. Main thread only (otherwise NH_BUSY); an unknown scene is
 * NH_STALE; triangles that all collapse are NH_SCENE_EMPTY. Nothing is retained. */
#define NH_SCENE_NAME_MAX 255u
#define NH_SCENE_MAX_VERTICES 0x10000000u
#define NH_SCENE_MAX_TRIANGLES 0x20000000u
#define NH_SCENE_EMPTY 9
typedef struct {
    uint32_t version, size;
    const char *scene;
    const char *name;
    const double *positions;   /* vertex_count x,y,z */
    const uint32_t *triangles; /* triangle_count vertex triples */
    const uint32_t *edges;     /* edge_count real-edge vertex pairs; may be null if 0 */
    uint64_t vertex_count, triangle_count, edge_count;
    uint32_t flags, reserved;
} NhSceneDisplayMesh;
typedef struct {
    uint32_t version, size;
    uint32_t vertices, edges, faces, session_uid;
    char object_name[NH_SCENE_NAME_MAX + 1];
    char mesh_name[NH_SCENE_NAME_MAX + 1];
} NhScenePublishResult;
int32_t nh_scene_display_mesh_check(const NhSceneDisplayMesh *mesh);
int32_t nh_scene_publish_display_mesh(const NhSceneDisplayMesh *mesh,
                                      NhScenePublishResult *result);
#ifdef __cplusplus
}
#endif
#endif
