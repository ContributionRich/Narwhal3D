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
    /* Area/region under the pointer (H1). Region-local point; all zero without a region. */
    uint32_t area, area_index, region;
    int32_t region_x, region_y;
    uint32_t region_width, region_height;
    uint32_t reserved;
} NhInputEvent;
#define NH_AREA_NONE 0u
#define NH_AREA_VIEW3D 1u
#define NH_AREA_INFO 2u
#define NH_AREA_STATUSBAR 3u
#define NH_AREA_TOPBAR 4u
#define NH_AREA_OTHER 15u
#define NH_REGION_NONE 0u
#define NH_REGION_MAIN 1u
#define NH_REGION_HEADER 2u
#define NH_REGION_FOOTER 3u
#define NH_REGION_TOOLS 4u
#define NH_REGION_SIDEBAR 5u
#define NH_REGION_TOOL_HEADER 6u
#define NH_REGION_OTHER 15u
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
/* Repeating main-thread timers (H4), pumped by the host with its monotonic clock. */
#define NH_TIMER_LIMIT 32u
#define NH_TIMER_MAX_INTERVAL_MS 3600000u
#define NH_TIMER_CONTINUE 0u
#define NH_TIMER_STOP 1u
typedef struct { uint32_t slot, generation; } NhTimerHandle;
typedef struct { int32_t status; NhTimerHandle handle; } NhTimerResult;
typedef uint32_t (*NhTimerCallback)(uintptr_t userdata, NhTimerHandle timer, uint64_t fired);
NhTimerResult nh_timer_schedule(NhSessionHandle session, uint32_t interval_ms,
                                NhTimerCallback callback, uintptr_t userdata, uint64_t now_ms);
int32_t nh_timer_cancel(NhSessionHandle session, NhTimerHandle timer);
uint32_t nh_timers_live(NhSessionHandle session);
NhPumpResult nh_timers_pump(NhSessionHandle session, uint64_t now_ms);
/* Clipboard (H3): UTF-8 text through the host's own clipboard. Main thread only. */
#define NH_CLIPBOARD_SYSTEM 0u
#define NH_CLIPBOARD_PRIMARY 1u
#define NH_CLIPBOARD_LIMIT (16u * 1024u * 1024u)
/* Host services table handed to an in-process native library at attach (R2). The
 * library keeps the pointer for the process lifetime; every entry is main-thread only and
 * returns NH_* statuses. Functions act on the host's default session. */
#define NH_HOST_API_VERSION 2u
/* R4 paint-time region source: the host asks for a region-local draw list (Draw-list ABI,
 * width/height equal to the region's) while it composes that region. `*bytes` stays owned
 * by the library until its next call. NH_OK with `*len == 0` paints nothing. */
typedef struct {
    uint32_t version, size;
    uint32_t area, area_index, region;
    uint32_t width, height;
    uint32_t reserved;
} NhRegionPaintRequest;
typedef int32_t (*NhRegionPaintCallback)(uintptr_t userdata, const NhRegionPaintRequest *request,
                                         const uint8_t **bytes, size_t *len);
typedef struct {
    uint32_t version, size;
    int32_t (*input_register)(NhInputCallback callback, uintptr_t userdata, NhCallbackHandle *out);
    int32_t (*input_unregister)(NhCallbackHandle callback);
    int32_t (*input_capture)(NhCallbackHandle callback);
    int32_t (*input_release)(NhCallbackHandle callback);
    int32_t (*clipboard_get)(uint32_t selection, uint8_t *buffer, uint32_t capacity, uint32_t *length);
    int32_t (*clipboard_set)(uint32_t selection, const uint8_t *utf8, uint32_t length);
    int32_t (*timer_schedule)(uint32_t interval_ms, NhTimerCallback callback, uintptr_t userdata,
                              NhTimerHandle *out);
    int32_t (*timer_cancel)(NhTimerHandle timer);
    /* Repaint the attached window on the next main-loop pass (coalesced). */
    int32_t (*redraw_request)(void);
    /* Version 2 (R4): install (or with NULL remove) the paint-time region source. */
    int32_t (*region_painter_set)(NhRegionPaintCallback callback, uintptr_t userdata);
} NhHostApi;
typedef int32_t (*NhHostAttach)(const NhHostApi *api);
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
 * A request is a preorder tree of parts. A mesh part is positions, polygons (face_offsets
 * of face_count + 1 entries into face_indices), loose edges, the vertex pairs to split at
 * (split_edges) and a program of NH_SCENE_OP_* steps -- the display producers' mesh
 * operations, run by the runtime in order. A group part (NH_SCENE_PART_GROUP) has no mesh
 * data; its `descendants` parts follow it and each child is appended into it through the
 * child's optional matrix (16 floats, column-major), as a block reference composes its
 * definition. Names are NUL-terminated UTF-8 of 1..NH_SCENE_NAME_MAX bytes; reserved
 * fields are zero. The core checks a request (nh_scene_mesh_check) before the host
 * touches any Blender data. nh_scene_publish_mesh builds the mesh with the runtime's own
 * mesh operators and either creates a mesh and an object linked to the named scene's
 * collection -- or, face-less, to `faceless_collection` when given (NH_SCENE_NEEDS_COLLECTION
 * if it does not exist yet) -- or (NH_SCENE_MODE_REPLACE) writes it into the existing
 * object `name`'s mesh. `transform` (optional, 16 floats) is applied to the finished mesh.
 * All or nothing; main thread only (otherwise NH_BUSY); an unknown scene or object is
 * NH_STALE; with NH_SCENE_REQUEST_REQUIRE_VERTICES an empty group is NH_SCENE_EMPTY.
 * Nothing is retained. */
#define NH_SCENE_NAME_MAX 255u
#define NH_SCENE_MAX_VERTICES 0x10000000u
#define NH_SCENE_MAX_CORNERS 0x20000000u
#define NH_SCENE_MAX_PARTS 0x100000u
#define NH_SCENE_PROGRAM_MAX 16u
#define NH_SCENE_EMPTY 9
#define NH_SCENE_NEEDS_COLLECTION 10
#define NH_SCENE_OP_RECALC_NORMALS 1u
#define NH_SCENE_OP_SHADE_SMOOTH 2u
#define NH_SCENE_OP_WELD 3u
#define NH_SCENE_OP_SPLIT_SHARP 4u
#define NH_SCENE_OP_SPLIT_LISTED 5u
#define NH_SCENE_OP_DISSOLVE_FLAT 6u
#define NH_SCENE_OP_FRAME_UV 7u
#define NH_SCENE_MODE_CREATE 0u
#define NH_SCENE_MODE_REPLACE 1u
#define NH_SCENE_MODE_MESH 2u /* a mesh datablock only (meshes.new + to_mesh), no object */
#define NH_SCENE_PART_GROUP 1u
#define NH_SCENE_REQUEST_REQUIRE_VERTICES 1u
typedef struct {
    uint32_t version, size;
    const double *positions;       /* vertex_count x,y,z */
    const uint32_t *face_offsets;  /* face_count + 1, from 0, non-decreasing */
    const uint32_t *face_indices;  /* face_offsets[face_count] vertex indices */
    const uint32_t *loose_edges;   /* loose_edge_count vertex pairs */
    const uint32_t *split_edges;   /* split_edge_count vertex pairs */
    const double *uv_frame;        /* origin, u, v: present iff the program has FRAME_UV */
    const float *matrix;           /* applied when appended to the parent group */
    const uint8_t *program;        /* program_length NH_SCENE_OP_* steps */
    uint64_t vertex_count, face_count, loose_edge_count, split_edge_count;
    uint32_t program_length, flags;
    uint32_t descendants, reserved;
    double weld_distance, sharp_angle, dissolve_angle;
} NhSceneMeshPart;
typedef struct {
    uint32_t version, size;
    const char *scene;               /* CREATE only */
    const char *name;                /* the new object's name, or the object to replace */
    const char *faceless_collection; /* CREATE only, optional */
    const NhSceneMeshPart *parts;
    const float *transform;          /* optional, column-major */
    uint64_t part_count;
    uint32_t mode, flags;
} NhSceneMeshRequest;
typedef struct {
    uint32_t version, size;
    uint32_t vertices, edges, faces, session_uid;
    char object_name[NH_SCENE_NAME_MAX + 1];
    char mesh_name[NH_SCENE_NAME_MAX + 1];
} NhScenePublishResult;
int32_t nh_scene_mesh_check(const NhSceneMeshRequest *request);
int32_t nh_scene_frame_uv(const double *frame, const double *point, double *out);
int32_t nh_scene_publish_mesh(const NhSceneMeshRequest *request, NhScenePublishResult *result);
/* S2 object lifecycle, placement and display state, behind the same opt-in. Every write
 * goes through the runtime's own property layer (RNA set + update, with the running
 * context) or its ID-property API, exactly as the Python attribute and item assignments
 * did. A property batch is checked whole -- the request here, every owner and property in
 * the runtime -- before any write, so a refused batch (NH_STALE for a missing owner,
 * NH_FAILED for a property the runtime refuses) changes nothing; writes apply in order. */
#define NH_SCENE_OWNER_OBJECT 1u
#define NH_SCENE_OWNER_MESH 2u
#define NH_SCENE_OWNER_COLLECTION 3u
#define NH_SCENE_VALUE_BOOL 1u        /* an allowed RNA boolean (see scene.rs) */
#define NH_SCENE_VALUE_MATRIX 2u      /* Object.matrix_world, 16 floats column-major */
#define NH_SCENE_VALUE_IDP_BOOL 3u    /* id[key] = bool */
#define NH_SCENE_VALUE_IDP_INT 4u     /* id[key] = int (32-bit) */
#define NH_SCENE_VALUE_IDP_DOUBLE 5u  /* id[key] = float */
#define NH_SCENE_VALUE_IDP_STRING 6u  /* id[key] = str */
#define NH_SCENE_IDP_NAME_MAX 63u
#define NH_SCENE_BATCH_MAX 0x100000u
typedef struct {
    uint32_t version, size;
    const char *owner;     /* the ID's name */
    const char *property;  /* RNA identifier, or the ID-property key */
    const char *text;      /* IDP_STRING value */
    const float *matrix;   /* VALUE_MATRIX */
    double number;         /* IDP_INT / IDP_DOUBLE value */
    uint32_t owner_type, kind;
    uint32_t flag, reserved; /* flag: the boolean value (0 or 1) */
} NhSceneProperty;
typedef struct {
    uint32_t version, size;
    const char *scene;               /* the scene whose collection gets the object */
    const char *name;                /* the new object's name */
    const char *mesh;                /* the existing data it uses (a mesh unless data_code) */
    uint64_t data_code;              /* 0: mesh; NH_SCENE_ID_CU / NH_SCENE_ID_CA */
} NhSceneObjectNew;
typedef struct {
    uint32_t version, size;
    const char *const *objects;      /* object names */
    uint64_t count;
    uint32_t flags, reserved;        /* NH_SCENE_REMOVE_ORPHAN_MESHES */
} NhSceneRemove;
#define NH_SCENE_REMOVE_ORPHAN_MESHES 1u
#define NH_SCENE_REMOVE_ORPHANS_MESH_ONLY 2u /* with ORPHAN_MESHES: other data kinds stay */
#define NH_SCENE_REMOVE_UNUSED_MESHES 4u    /* alone: the names are meshes, deleted if unused */
typedef struct {
    uint32_t version, size;
    const char *scene;
    const char *name;                /* the app-drawn collection */
    uint32_t flags, reserved;        /* NH_SCENE_COLLECTION_APP_DRAWN */
} NhSceneCollection;
#define NH_SCENE_COLLECTION_APP_DRAWN 1u
int32_t nh_scene_property_check(const NhSceneProperty *properties, uint64_t count);
int32_t nh_scene_set_properties(const NhSceneProperty *properties, uint64_t count);
int32_t nh_scene_object_new_check(const NhSceneObjectNew *request);
int32_t nh_scene_object_new(const NhSceneObjectNew *request, NhScenePublishResult *result);
int32_t nh_scene_remove_check(const NhSceneRemove *request);
int32_t nh_scene_remove(const NhSceneRemove *request, uint64_t *removed);
int32_t nh_scene_collection_check(const NhSceneCollection *request);
int32_t nh_scene_app_collection(const NhSceneCollection *request);

/* S3: display materials. `nh_scene_append_material` makes the material the display code
 * made through the runtime's own RNA functions (`bpy.data.materials.get/new`, node
 * lookups, `nodes.new`, `images.load`, `links.new`, socket values) and appends it to the
 * mesh (`mesh.materials.append`). LAYER: `narwhal_layer_<i>` with its Base Color set on
 * creation. PICTURE: an Image Texture on Base Color and Alpha; an unreadable image leaves
 * the material untextured and sets NH_SCENE_MATERIAL_IMAGE_UNREADABLE in *flags. */
#define NH_SCENE_MATERIAL_LAYER 1u
#define NH_SCENE_MATERIAL_PICTURE 2u
#define NH_SCENE_MATERIAL_APPEND_TO_MESH 3u  /* an existing material, appended to a mesh */
#define NH_SCENE_MATERIAL_APPEND_TO_CURVE 4u /* ... to a legacy curve */
#define NH_SCENE_MATERIAL_IMAGE_UNREADABLE 1u
#define NH_SCENE_PATH_MAX 4095u
typedef struct {
    uint32_t version, size;
    const char *mesh;     /* the mesh whose material slots grow */
    const char *material; /* looked up by this full name first */
    const char *image;    /* PICTURE: absolute image path; LAYER: NULL */
    double color[4];      /* LAYER: Base Color (0..1) on creation; PICTURE: zero */
    uint32_t kind, reserved;
} NhSceneMaterial;
int32_t nh_scene_material_check(const NhSceneMaterial *request);
int32_t nh_scene_append_material(const NhSceneMaterial *request, uint32_t *flags);

/* S4: selection. `nh_scene_select` makes the selection writes the display code made:
 * `ob.select_set(False)` for each `deselect` name, `ob.select_set(True)` for each `select`
 * name (through the runtime's RNA function, so a refused one is skipped as the Python
 * `try/except` skipped it, and a name with no object is skipped), then -- with
 * NH_SCENE_SELECT_SET_ACTIVE -- `view_layer.objects.active = <active or None>`. *applied
 * receives how many select_set calls succeeded. */
#define NH_SCENE_SELECT_SET_ACTIVE 1u
typedef struct {
    uint32_t version, size;
    const char *const *deselect;
    uint64_t deselect_count;
    const char *const *select;
    uint64_t select_count;
    const char *active;   /* NULL with SET_ACTIVE clears the active object */
    uint32_t flags, reserved;
} NhSceneSelect;
int32_t nh_scene_select_check(const NhSceneSelect *request);
int32_t nh_scene_select(const NhSceneSelect *request, uint64_t *applied);

/* S6: the library thumbnail scene. Datablocks through `bpy.data.<collection>.new/remove`,
 * allowlisted property paths through the RNA path layer (set + update, enums by
 * identifier, ID pointers by name), POLY splines through `splines.new` / `points.add`,
 * and the still render through the render operator exactly as `bpy.ops` calls it. */
#define NH_SCENE_ID(a, b) ((uint32_t)(a) | ((uint32_t)(b) << 8))
#define NH_SCENE_ID_OB NH_SCENE_ID('O', 'B')
#define NH_SCENE_ID_ME NH_SCENE_ID('M', 'E')
#define NH_SCENE_ID_CU NH_SCENE_ID('C', 'U')
#define NH_SCENE_ID_CA NH_SCENE_ID('C', 'A')
#define NH_SCENE_ID_MA NH_SCENE_ID('M', 'A')
#define NH_SCENE_ID_WO NH_SCENE_ID('W', 'O')
#define NH_SCENE_ID_SCE NH_SCENE_ID('S', 'C')
#define NH_SCENE_RNA_BOOL 1u
#define NH_SCENE_RNA_INT 2u
#define NH_SCENE_RNA_FLOAT 3u
#define NH_SCENE_RNA_TEXT 4u /* an enum identifier or a string */
#define NH_SCENE_RNA_ID 5u   /* an ID pointer by name; NULL text assigns None */
typedef struct {
    uint32_t version, size;
    const char *owner;   /* the owning ID's name */
    const char *path;    /* an allowlisted RNA path from that ID */
    const char *text;
    const double *values;
    uint32_t owner_code, kind, value_count, reserved;
} NhSceneRna;
typedef struct {
    uint32_t version, size;
    const char *name;
    const char *kind;    /* curves.new type ("CURVE"); NULL otherwise */
    uint32_t code, reserved;
} NhSceneDataNew;
typedef struct {
    uint32_t version, size;
    const char *const *names;
    const uint32_t *codes;
    uint64_t count, reserved;
} NhSceneDataRemove;
typedef struct {
    uint32_t version, size;
    const char *curve;
    const double *points; /* 6 per segment: one 2-point POLY spline each */
    uint64_t segments, reserved;
} NhScenePolylines;
#define NH_SCENE_RENDER_WRITE_STILL 1u
typedef struct {
    uint32_t version, size;
    const char *scene;
    uint32_t flags, reserved;
} NhSceneRender;
int32_t nh_scene_rna_check(const NhSceneRna *entries, uint64_t count);
int32_t nh_scene_rna_set(const NhSceneRna *entries, uint64_t count);
int32_t nh_scene_data_new_check(const NhSceneDataNew *request);
int32_t nh_scene_data_new(const NhSceneDataNew *request, NhScenePublishResult *result);
int32_t nh_scene_data_remove_check(const NhSceneDataRemove *request);
int32_t nh_scene_data_remove(const NhSceneDataRemove *request);
int32_t nh_scene_polylines_check(const NhScenePolylines *request);
int32_t nh_scene_polylines(const NhScenePolylines *request);
int32_t nh_scene_render_check(const NhSceneRender *request);
int32_t nh_scene_render(const NhSceneRender *request);
#ifdef __cplusplus
}
#endif
#endif
