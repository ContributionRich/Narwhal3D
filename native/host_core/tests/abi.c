#include "host_core.h"
#include <assert.h>
#include <string.h>
_Static_assert(sizeof(NhConfig) == 16, "config ABI");
_Static_assert(sizeof(NhEvent) == 32, "event ABI");
_Static_assert(sizeof(NhSessionHandle) == 8, "handle ABI");
_Static_assert(sizeof(NhTaskHandle) == 8, "task handle ABI");
_Static_assert(sizeof(NhTaskResult) == 12 && offsetof(NhTaskResult, handle) == 4, "task result ABI");
_Static_assert(sizeof(NhTaskReceipt) == 8 && sizeof(NhPumpResult) == 8, "task receipt ABI");
_Static_assert(sizeof(NhDocumentHandle) == 8 && sizeof(NhWindowHandle) == 8, "typed handle ABI");
_Static_assert(sizeof(NhDocumentResult) == 12 && sizeof(NhWindowResult) == 12, "typed result ABI");
_Static_assert(sizeof(NhRedrawResult) == 8, "redraw result ABI");
_Static_assert(sizeof(NhInputEvent) == 92 && offsetof(NhInputEvent, window) == 8 &&
               offsetof(NhInputEvent, flags) == 36 && offsetof(NhInputEvent, x) == 40 &&
               offsetof(NhInputEvent, text) == 52 && offsetof(NhInputEvent, area) == 60 &&
               offsetof(NhInputEvent, region) == 68 && offsetof(NhInputEvent, region_x) == 72 &&
               offsetof(NhInputEvent, region_height) == 84 && offsetof(NhInputEvent, reserved) == 88,
               "input event ABI");
_Static_assert(sizeof(NhTimerHandle) == 8 && sizeof(NhTimerResult) == 12 &&
               offsetof(NhTimerResult, handle) == 4, "timer ABI");
_Static_assert(sizeof(NhHostApi) == 8 + 10 * sizeof(void *) &&
               offsetof(NhHostApi, input_register) == 8, "host api table ABI");
_Static_assert(sizeof(NhRegionPaintRequest) == 32 && offsetof(NhRegionPaintRequest, area) == 8 &&
               offsetof(NhRegionPaintRequest, height) == 24, "region paint request ABI");
_Static_assert(sizeof(NhInputResult) == 12, "input result ABI");
_Static_assert(sizeof(NhStartupProfile) == 32 && offsetof(NhStartupProfile, length_unit) == 16 &&
               offsetof(NhStartupProfile, marker_name) == 24, "startup profile ABI");
_Static_assert(sizeof(NhStartupReport) == 32 && offsetof(NhStartupReport, reserved) == 24,
               "startup report ABI");
_Static_assert(sizeof(NhSceneMeshPart) == 144 && offsetof(NhSceneMeshPart, vertex_count) == 72 &&
               offsetof(NhSceneMeshPart, program_length) == 104 &&
               offsetof(NhSceneMeshPart, weld_distance) == 120, "scene mesh part ABI");
_Static_assert(sizeof(NhSceneMeshRequest) == 64 && offsetof(NhSceneMeshRequest, part_count) == 48 &&
               offsetof(NhSceneMeshRequest, mode) == 56, "scene mesh request ABI");
_Static_assert(sizeof(NhScenePublishResult) == 24 + 2 * (NH_SCENE_NAME_MAX + 1) &&
               offsetof(NhScenePublishResult, object_name) == 24, "scene publish result ABI");
_Static_assert(sizeof(NhSceneProperty) == 64 && offsetof(NhSceneProperty, number) == 40 &&
               offsetof(NhSceneProperty, owner_type) == 48, "scene property ABI");
_Static_assert(sizeof(NhSceneObjectNew) == 40 && sizeof(NhSceneRemove) == 32 &&
               offsetof(NhSceneRemove, count) == 16 && sizeof(NhSceneCollection) == 32,
               "scene lifecycle ABI");
_Static_assert(sizeof(NhSceneMaterial) == 72 && offsetof(NhSceneMaterial, color) == 32 &&
               offsetof(NhSceneMaterial, kind) == 64, "scene material ABI");
_Static_assert(sizeof(NhSceneSelect) == 56 && offsetof(NhSceneSelect, active) == 40,
               "scene selection ABI");
_Static_assert(sizeof(NhSceneRna) == 56 && offsetof(NhSceneRna, owner_code) == 40 &&
               sizeof(NhSceneDataNew) == 32 && sizeof(NhSceneDataRemove) == 40 &&
               sizeof(NhScenePolylines) == 40 && sizeof(NhSceneRender) == 24,
               "thumbnail scene ABI");
static unsigned inputs;
static uint32_t input(uintptr_t data, NhInputEvent event) {
    assert(data == 23 && event.kind == NH_INPUT_KEY && event.text_len == 3);
    assert(event.text[0] == 0xE2 && event.text[1] == 0x82 && event.text[2] == 0xAC);
    assert(event.flags == NH_INPUT_FLAG_CAPTURED && event.modifiers == NH_MOD_SHIFT);
    ++inputs;
    return NH_INPUT_HANDLED;
}
static unsigned calls, redraws, ticks;
static uint32_t tick(uintptr_t data, NhTimerHandle timer, uint64_t fired) {
    assert(data == 5 && timer.slot != 0 && fired == ticks + 1);
    ++ticks;
    return fired == 2 ? NH_TIMER_STOP : NH_TIMER_CONTINUE;
}
static int32_t redraw(uintptr_t data, NhWindowHandle window) {
    assert(data == 71 && window.slot != 0);
    ++redraws;
    return NH_OK;
}
static NhSessionHandle own_session, other_session;
static NhCallbackHandle own_callback;
static void receive(uintptr_t data, NhEvent event) {
    assert(data == 19 && event.payload == 81);
    ++calls;
    NhObjectResult other = nh_object_create(other_session);
    assert(other.status == NH_OK);
    NhEvent forwarded = event;
    forwarded.object = other.handle;
    assert(nh_dispatch(other_session, forwarded) == NH_OK);
    assert(nh_object_invalidate(other_session, other.handle) == NH_OK);
    assert(nh_object_create(own_session).status == NH_BUSY);
    assert(nh_object_invalidate(own_session, event.object) == NH_BUSY);
    assert(nh_dispatch(own_session, event) == NH_BUSY);
    assert(nh_callback_unregister(own_session, own_callback) == NH_BUSY);
    assert(nh_session_destroy(own_session) == NH_BUSY);
}
int main(void) {
    NhConfig config = {NH_ABI_VERSION, sizeof(NhConfig), 0};
    NhSessionResult s = nh_session_create(config);
    assert(s.status == NH_OK);
    own_session = s.handle;
    NhSessionResult other = nh_session_create(config);
    assert(other.status == NH_OK);
    other_session = other.handle;
    NhObjectResult o = nh_object_create(s.handle);
    assert(o.status == NH_OK);
    NhDocumentResult doc = nh_document_create(s.handle);
    assert(doc.status == NH_OK);
    NhWindowResult win = nh_window_create(s.handle, doc.handle);
    assert(win.status == NH_OK);
    assert(nh_redraw_request(s.handle, win.handle) == NH_OK);
    assert(nh_redraw_request(s.handle, win.handle) == NH_OK);
    NhRedrawResult drawn = nh_redraw_dispatch(s.handle, win.handle, redraw, 71);
    assert(drawn.status == NH_OK && drawn.delivered == 1 && redraws == 1);
    assert(nh_redraw_dispatch(s.handle, win.handle, redraw, 71).delivered == 0);
    NhCallbackResult ic = nh_input_register(s.handle, input, 23);
    assert(ic.status == NH_OK);
    assert(nh_input_capture(s.handle, win.handle, ic.handle) == NH_OK);
    NhInputEvent key = {0};
    key.version = NH_ABI_VERSION;
    key.size = sizeof(NhInputEvent);
    key.window = win.handle;
    key.kind = NH_INPUT_KEY;
    key.value = NH_INPUT_PRESS;
    key.code = NH_KEY_UNMAPPED;
    key.modifiers = NH_MOD_SHIFT;
    key.text_len = 3;
    key.text[0] = 0xE2; key.text[1] = 0x82; key.text[2] = 0xAC;
    NhInputResult routed = nh_input_dispatch(s.handle, key);
    assert(routed.status == NH_OK && routed.handled == 1 && routed.delivered == 1 && inputs == 1);
    key.text_len = 4; /* an embedded NUL is a second scalar: refused, never truncated */
    assert(nh_input_dispatch(s.handle, key).status == NH_MALFORMED && inputs == 1);
    key.text_len = 3;
    assert(nh_input_unregister(s.handle, ic.handle) == NH_OK);
    assert(nh_input_dispatch(s.handle, key).delivered == 0);
    assert(nh_document_invalidate(s.handle, doc.handle) == NH_OK);
    assert(nh_redraw_request(s.handle, win.handle) == NH_STALE);
    NhDocumentResult doc2 = nh_document_create(s.handle);
    assert(doc2.status == NH_OK);
    NhWindowResult win_a = nh_window_create(s.handle, doc2.handle);
    NhWindowResult win_b = nh_window_create(s.handle, doc2.handle);
    assert(win_a.status == NH_OK && win_b.status == NH_OK);
    assert(nh_redraw_request(s.handle, win_a.handle) == NH_OK);
    assert(nh_redraw_request(s.handle, win_b.handle) == NH_OK);
    assert(nh_window_invalidate(s.handle, win_a.handle) == NH_OK);
    assert(nh_redraw_request(s.handle, win_a.handle) == NH_STALE);
    assert(nh_redraw_dispatch(s.handle, win_b.handle, redraw, 71).delivered == 1 && redraws == 2);
    assert(nh_redraw_request(s.handle, win_b.handle) == NH_OK);
    NhCallbackResult c = nh_callback_register(s.handle, receive, 19);
    assert(c.status == NH_OK);
    own_callback = c.handle;
    NhEvent event = {NH_ABI_VERSION, sizeof(NhEvent), o.handle, 1, 0, 81};
    assert(nh_dispatch(s.handle, event) == NH_OK && calls == 1);
    NhTaskResult task = nh_task_submit(s.handle, event);
    assert(task.status == NH_OK);
    assert(nh_task_poll(s.handle, task.handle).state == NH_TASK_QUEUED);
    NhPumpResult pumped = nh_tasks_pump(s.handle, 1);
    assert(pumped.status == NH_OK && pumped.completed == 1 && calls == 2);
    assert(nh_task_poll(s.handle, task.handle).state == NH_TASK_COMPLETED);
    assert(nh_task_cancel(s.handle, task.handle) == NH_CLOSED);
    assert(nh_task_release(s.handle, task.handle) == NH_OK);
    assert(nh_task_poll(s.handle, task.handle).status == NH_STALE);
    task = nh_task_submit(s.handle, event);
    assert(task.status == NH_OK);
    assert(nh_task_cancel(s.handle, task.handle) == NH_OK);
    assert(nh_task_cancel(s.handle, task.handle) == NH_OK);
    assert(nh_tasks_pump(s.handle, 1).completed == 0);
    assert(nh_task_release(s.handle, task.handle) == NH_OK);
    assert(nh_tasks_close(s.handle) == NH_OK);
    assert(nh_task_submit(s.handle, event).status == NH_CLOSED);
    assert(nh_redraw_dispatch(s.handle, win_b.handle, redraw, 71).status == NH_CLOSED);
    assert(nh_document_create(s.handle).status == NH_CLOSED);
    assert(nh_callback_unregister(s.handle, c.handle) == NH_OK);
    assert(nh_dispatch(s.handle, event) == NH_OK && calls == 2);
    assert(nh_object_invalidate(s.handle, o.handle) == NH_OK);
    assert(nh_dispatch(s.handle, event) == NH_STALE);
    assert(nh_session_destroy(s.handle) == NH_OK);
    assert(nh_task_poll(s.handle, task.handle).status == NH_STALE);
    assert(nh_tasks_pump(s.handle, 1).status == NH_STALE);
    assert(nh_redraw_request(s.handle, win_b.handle) == NH_STALE);
    assert(nh_session_destroy(other_session) == NH_OK);
    NhStartupProfile profile = {NH_ABI_VERSION, sizeof(NhStartupProfile), 0, 0, 0, 0};
    assert(nh_startup_profile(&profile) == NH_OK && profile.steps == NH_STARTUP_STEPS_ALL);
    assert(profile.unit_system == NH_STARTUP_UNIT_SYSTEM_METRIC);
    assert(strcmp(profile.length_unit, "MILLIMETERS") == 0);
    assert(strcmp(profile.marker_name, "NARWHAL3D_NATIVE_STARTUP") == 0);
    NhStartupReport report = {NH_ABI_VERSION, sizeof(NhStartupReport), NH_STARTUP_STEPS_ALL, 0, 1, 1, 0};
    char marker[NH_STARTUP_MARKER_CAPACITY];
    assert(nh_startup_commit(&report, 4242, marker, sizeof marker) == NH_OK);
    assert(strcmp(marker, "1:4242") == 0);
    report.applied = NH_STARTUP_STEPS_ALL & ~NH_STARTUP_NO_SPLASH;
    assert(nh_startup_commit(&report, 4242, marker, sizeof marker) == NH_STARTUP_INCOMPLETE);
    assert(marker[0] == 0);
    const double positions[] = {0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1};
    const uint32_t offsets[] = {0, 3, 6, 9, 12};
    const uint32_t indices[] = {0, 2, 1, 0, 1, 3, 1, 2, 3, 0, 3, 2};
    uint32_t edges[] = {0, 1, 0, 2, 0, 3, 1, 2, 1, 3, 2, 3};
    const uint8_t program[] = {NH_SCENE_OP_RECALC_NORMALS, NH_SCENE_OP_SPLIT_LISTED,
                               NH_SCENE_OP_RECALC_NORMALS, NH_SCENE_OP_SHADE_SMOOTH};
    NhSceneMeshPart part = {NH_ABI_VERSION, sizeof(NhSceneMeshPart), positions, offsets, indices,
                            NULL, edges, NULL, NULL, program, 4, 4, 0, 6, 4, 0, 0, 0,
                            0.0, 0.0, 0.0};
    NhSceneMeshRequest mesh = {NH_ABI_VERSION, sizeof(NhSceneMeshRequest), "Scene", "Box1", NULL,
                               &part, NULL, 1, NH_SCENE_MODE_CREATE, 0};
    assert(nh_scene_mesh_check(&mesh) == NH_OK);
    edges[1] = 0;
    assert(nh_scene_mesh_check(&mesh) == NH_MALFORMED);
    const float identity[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1};
    NhSceneProperty props[2] = {
        {NH_ABI_VERSION, sizeof(NhSceneProperty), "Box1", "show_wire", NULL, NULL, 0.0,
         NH_SCENE_OWNER_OBJECT, NH_SCENE_VALUE_BOOL, 1, 0},
        {NH_ABI_VERSION, sizeof(NhSceneProperty), "Box1", "matrix_world", NULL, identity, 0.0,
         NH_SCENE_OWNER_OBJECT, NH_SCENE_VALUE_MATRIX, 0, 0}};
    assert(nh_scene_property_check(props, 2) == NH_OK);
    props[0].property = "location";
    assert(nh_scene_property_check(props, 2) == NH_MALFORMED);
    const char *names[] = {"Box1", "Box2"};
    NhSceneRemove removal = {NH_ABI_VERSION, sizeof(NhSceneRemove), names, 2,
                             NH_SCENE_REMOVE_ORPHAN_MESHES, 0};
    assert(nh_scene_remove_check(&removal) == NH_OK);
    NhSceneCollection collection = {NH_ABI_VERSION, sizeof(NhSceneCollection), "Scene",
                                    "narwhal_curves", NH_SCENE_COLLECTION_APP_DRAWN, 0};
    assert(nh_scene_collection_check(&collection) == NH_OK);
    NhSceneObjectNew shared = {NH_ABI_VERSION, sizeof(NhSceneObjectNew), "Scene", "Box1.001",
                               "Box1", 0};
    assert(nh_scene_object_new_check(&shared) == NH_OK);
    NhSceneMaterial layer = {NH_ABI_VERSION, sizeof(NhSceneMaterial), "Box1", "narwhal_layer_0",
                             NULL, {0.5, 0.25, 1.0, 1.0}, NH_SCENE_MATERIAL_LAYER, 0};
    assert(nh_scene_material_check(&layer) == NH_OK);
    layer.image = "/tmp/a.png";
    assert(nh_scene_material_check(&layer) == NH_MALFORMED);
    NhSceneRemove rollback = {NH_ABI_VERSION, sizeof(NhSceneRemove), names, 2,
                              NH_SCENE_REMOVE_UNUSED_MESHES, 0};
    assert(nh_scene_remove_check(&rollback) == NH_OK);
    NhSceneSelect selection = {NH_ABI_VERSION, sizeof(NhSceneSelect), names, 2, names, 1,
                               "Box1", NH_SCENE_SELECT_SET_ACTIVE, 0};
    assert(nh_scene_select_check(&selection) == NH_OK);
    selection.flags = 0;
    assert(nh_scene_select_check(&selection) == NH_MALFORMED);
    const double resolution[] = {256};
    NhSceneRna write = {NH_ABI_VERSION, sizeof(NhSceneRna), "Scene", "render.resolution_x",
                        NULL, resolution, NH_SCENE_ID_SCE, NH_SCENE_RNA_INT, 1, 0};
    assert(nh_scene_rna_check(&write, 1) == NH_OK);
    write.path = "render.engine";
    assert(nh_scene_rna_check(&write, 1) == NH_OK);
    write.path = "frame_current";
    assert(nh_scene_rna_check(&write, 1) == NH_MALFORMED);
    NhSceneRender still = {NH_ABI_VERSION, sizeof(NhSceneRender), "Scene",
                           NH_SCENE_RENDER_WRITE_STILL, 0};
    assert(nh_scene_render_check(&still) == NH_OK);
    NhSessionResult timed = nh_session_create(config);
    assert(timed.status == NH_OK);
    NhTimerResult timer = nh_timer_schedule(timed.handle, 10, tick, 5, 100);
    assert(timer.status == NH_OK && nh_timers_live(timed.handle) == 1);
    assert(nh_timers_pump(timed.handle, 109).completed == 0);
    assert(nh_timers_pump(timed.handle, 110).completed == 1 && ticks == 1);
    assert(nh_timers_pump(timed.handle, 120).completed == 1 && ticks == 2);
    assert(nh_timers_live(timed.handle) == 0);
    assert(nh_timer_cancel(timed.handle, timer.handle) == NH_STALE);
    assert(nh_session_destroy(timed.handle) == NH_OK);
}
