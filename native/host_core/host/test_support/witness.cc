#include "WM_narwhal_host_core.hh"
#include "BKE_context.hh"
#include "DNA_windowmanager_types.h"
#include "WM_api.hh"
#include "WM_types.hh"
#include <cstdlib>
#include <cstring>
#include <cassert>
#include <cstdio>
#include <chrono>
#include <string>
#include <thread>
using namespace blender;
static void set_env(const char *name, const char *value)
{
#ifdef _WIN32
  _putenv_s(name, value);
#else
  setenv(name, value, 1);
#endif
}
static void unset_env(const char *name)
{
#ifdef _WIN32
  _putenv_s(name, "");
#else
  unsetenv(name);
#endif
}
bool test_main_thread = true;
static unsigned fake_frees = 0;
static unsigned redraw_calls = 0;
void blender::WM_event_add_notifier_ex(wmWindowManager *wm, const wmWindow *win,
                                      unsigned int type, void *reference)
{
  assert(test_main_thread && wm && win && type == NC_WINDOW && !reference);
  ++redraw_calls;
}
#ifndef _WIN32
static unsigned poll_busy = 0, release_busy = 0;
static unsigned register_busy = 0, close_busy = 0, destroy_busy = 0;
extern "C" NhCallbackResult __real_nh_callback_register(NhSessionHandle, NhCallback, uintptr_t);
extern "C" int __real_nh_tasks_close(NhSessionHandle);
extern "C" int __real_nh_session_destroy(NhSessionHandle);
extern "C" NhCallbackResult __wrap_nh_callback_register(NhSessionHandle h, NhCallback cb, uintptr_t u)
{
  if (register_busy != 0) { --register_busy; return {NH_BUSY, {}}; }
  return __real_nh_callback_register(h, cb, u);
}
extern "C" int __wrap_nh_tasks_close(NhSessionHandle h)
{
  if (close_busy != 0) { --close_busy; return NH_BUSY; }
  return __real_nh_tasks_close(h);
}
extern "C" int __wrap_nh_session_destroy(NhSessionHandle h)
{
  if (destroy_busy != 0) { --destroy_busy; return NH_BUSY; }
  return __real_nh_session_destroy(h);
}
static unsigned scheduled_calls = 0;
extern "C" void count_scheduled(uintptr_t, NhEvent event) noexcept
{
  if (event.kind == 2) { ++scheduled_calls; }
}
extern "C" NhTaskReceipt __real_nh_task_poll(NhSessionHandle, NhTaskHandle);
extern "C" int __real_nh_task_release(NhSessionHandle, NhTaskHandle);
extern "C" NhTaskReceipt __wrap_nh_task_poll(NhSessionHandle h, NhTaskHandle t)
{
  if (poll_busy != 0) { --poll_busy; return {NH_BUSY, 0}; }
  return __real_nh_task_poll(h, t);
}
extern "C" int __wrap_nh_task_release(NhSessionHandle h, NhTaskHandle t)
{
  if (release_busy != 0) { --release_busy; return NH_BUSY; }
  return __real_nh_task_release(h, t);
}
static void lifecycle_retry_case(bContext &c, bool destroy)
{
  register_busy = 1;
  WM_narwhal_host_core_tick(&c);
  const NhSessionHandle session = WM_narwhal_host_core_test_session();
  assert(session.slot != 0 && WM_narwhal_host_core_test_object().slot == 0);
  WM_narwhal_host_core_tick(&c);
  assert(WM_narwhal_host_core_test_object().slot != 0);
  if (destroy) { destroy_busy = 1; } else { close_busy = 1; }
  assert(!WM_narwhal_host_core_exit());
  WM_narwhal_host_core_tick(&c); // Stopped sessions still retry nonblocking drain.
  assert(nh_tasks_pump(session, 1).status == NH_STALE);
  assert(WM_narwhal_host_core_exit());
}
static void fake_destructive_boundary();
static void contention_case(bContext &c)
{
  WM_narwhal_host_core_tick(&c);
  const NhSessionHandle session = WM_narwhal_host_core_test_session();
  const NhObjectHandle original = WM_narwhal_host_core_test_object();
  assert(nh_callback_register(session, count_scheduled, 0).status == NH_OK);
  poll_busy = 1; // Invalidation succeeds, subsequent receipt observation contends.
  fake_destructive_boundary();
  assert(fake_frees == 1);
  assert(WM_narwhal_host_core_test_object().slot == 0);
  WM_narwhal_host_core_tick(&c);
  assert(WM_narwhal_host_core_test_object().generation != original.generation);
  release_busy = 1; // Completed task cannot be released until a later tick.
  WM_narwhal_host_core_tick(&c);
  WM_narwhal_host_core_tick(&c);
  assert(scheduled_calls == 1); // Completed task is not replayed during cleanup.
  WM_narwhal_host_core_tick(&c);
  assert(scheduled_calls == 2); // Later tasks still run after cleanup contention.
  // A second invalidation still succeeds after recovery.
  fake_destructive_boundary();
  assert(fake_frees == 2);
  WM_narwhal_host_core_tick(&c);
  release_busy = 1;
  WM_narwhal_host_core_tick(&c);
  poll_busy = 1; // Shutdown must not depend on receipt observation succeeding.
  WM_narwhal_host_core_exit();
  assert(nh_tasks_pump(session, 1).status == NH_STALE);
}
#endif
static void fake_destructive_boundary()
{
  NarwhalHostCoreLifetimeGuard guard;
  if (!guard) {
    return;
  }
  ++fake_frees;
}
extern "C" void busy_callback(uintptr_t, NhEvent) noexcept
{
  const unsigned before = fake_frees;
  fake_destructive_boundary();
  assert(fake_frees == before); // BUSY must not authorize freeing anything.
}
static void redraw_case(bContext &c)
{
  set_env("NARWHAL_HOST_CORE_REDRAW_PILOT", "1");
  c.wm->windows.first = c.win;
  c.win = nullptr; // Match real WM main-loop context outside window handlers.
  WM_narwhal_host_core_tick(&c);
  assert(redraw_calls == 1); // 32 worker requests coalesce into one native notifier.
  const NhSessionHandle session = WM_narwhal_host_core_test_session();
  const NhWindowHandle window = WM_narwhal_host_core_test_window();
  const NhDocumentHandle document = WM_narwhal_host_core_test_document();
  WM_narwhal_host_core_tick(&c);
  assert(redraw_calls == 1);
  test_main_thread = false;
  assert(nh_redraw_request(session, window) == NH_OK);
  WM_narwhal_host_core_tick(&c);
  assert(redraw_calls == 1);
  test_main_thread = true;
  WM_narwhal_host_core_tick(&c);
  assert(redraw_calls == 2);
  fake_destructive_boundary();
  assert(nh_redraw_request(session, window) == NH_STALE);
  assert(nh_window_create(session, document).status == NH_STALE);
  WM_narwhal_host_core_tick(&c);
  assert(redraw_calls == 2);
  WM_narwhal_host_core_exit();
  assert(nh_redraw_request(session, WM_narwhal_host_core_test_window()) == NH_STALE);
}
static void lifetime_case(bContext &c, wmWindowManager &wm)
{
  WM_narwhal_host_core_tick(&c);
  const NhSessionHandle session = WM_narwhal_host_core_test_session();
  const NhObjectHandle original = WM_narwhal_host_core_test_object();
  assert(original.slot != 0);
  const NhEvent stale{NH_ABI_VERSION, sizeof(NhEvent), original, 1, 0, 100};
  const NhTaskResult pending = nh_task_submit(session, stale);
  assert(pending.status == NH_OK);
  assert(nh_task_poll(session, pending.handle).state == NH_TASK_QUEUED);
  {
    NarwhalHostCoreLifetimeGuard guard;
    assert(guard);
    // A replacement can reuse all addresses; change/revert before the next tick.
    void *saved = wm.runtime;
    wm.runtime = &wm;
    wm.runtime = saved;
    assert(nh_dispatch(session, stale) == NH_STALE);
    assert(nh_task_poll(session, pending.handle).state == NH_TASK_CANCELLED);
    assert(nh_task_release(session, pending.handle) == NH_OK);
    assert(nh_tasks_pump(session, 1).completed == 0);
    WM_narwhal_host_core_tick(&c);
    assert(WM_narwhal_host_core_test_object().slot == 0);
    {
      NarwhalHostCoreLifetimeGuard nested;
      assert(nested);
    }
    WM_narwhal_host_core_tick(&c);
    assert(WM_narwhal_host_core_test_object().slot == 0);
  }
  WM_narwhal_host_core_tick(&c);
  const NhObjectHandle replacement = WM_narwhal_host_core_test_object();
  assert(replacement.slot == original.slot && replacement.generation != original.generation);
  assert(nh_dispatch(session, stale) == NH_STALE);
  // A second notification with identities entirely unchanged is also authoritative.
  fake_destructive_boundary();
  assert(fake_frees == 1);
  const NhEvent previous{NH_ABI_VERSION, sizeof(NhEvent), replacement, 1, 0, 100};
  assert(nh_dispatch(session, previous) == NH_STALE);
  WM_narwhal_host_core_tick(&c);
  const NhObjectHandle current = WM_narwhal_host_core_test_object();
  assert(current.generation != replacement.generation);
  test_main_thread = false;
  fake_destructive_boundary();
  assert(fake_frees == 1);
  test_main_thread = true;
  assert(WM_narwhal_host_core_test_object().generation == current.generation);
  const NhCallbackResult cb = nh_callback_register(session, busy_callback, 0);
  assert(cb.status == NH_OK);
  const NhEvent live{NH_ABI_VERSION, sizeof(NhEvent), current, 1, 0, 100};
  assert(nh_dispatch(session, live) == NH_OK);
  assert(fake_frees == 1);
  assert(WM_narwhal_host_core_test_object().generation == current.generation);
  assert(nh_callback_unregister(session, cb.handle) == NH_OK);
  fake_destructive_boundary();
  assert(fake_frees == 2);
  assert(nh_dispatch(session, live) == NH_STALE);
  WM_narwhal_host_core_tick(&c);
  const NhTaskResult abandoned = nh_task_submit(session,
      {NH_ABI_VERSION, sizeof(NhEvent), WM_narwhal_host_core_test_object(), 2, 0, 999});
  assert(abandoned.status == NH_OK);
  WM_narwhal_host_core_exit();
  assert(nh_task_poll(session, abandoned.handle).status == NH_STALE);
  assert(nh_tasks_pump(session, 1).status == NH_STALE);
}
static wmEvent make_event(wmEventType type, short val, const char *text = "",
                          unsigned modifiers = 0, unsigned flag = 0)
{
  wmEvent e{};
  e.type = type;
  e.val = val;
  e.xy[0] = 40;
  e.xy[1] = 50;
  std::strncpy(e.utf8_buf, text, sizeof(e.utf8_buf));
  e.modifier = wmEventModifierFlag(modifiers);
  e.flag = eWM_EventFlag(flag);
  return e;
}
static void input_case(bContext &c)
{
  const wmEvent f23 = make_event(EVT_F23KEY, KM_PRESS);
  const wmEvent f24 = make_event(EVT_F24KEY, KM_PRESS);
  // Input probe off: events are published to the default session, but no probe
  // observer or capture receiver exists, so nothing is consumed or logged.
  unset_env("NARWHAL_HOST_CORE_INPUT_PILOT");
  WM_narwhal_host_core_tick(&c);
  assert(!WM_narwhal_host_core_input(&c, c.win, &f24));
  std::fprintf(stderr, "WITNESS input-disabled-end\n");
  set_env("NARWHAL_HOST_CORE_INPUT_PILOT", "1");
  c.win->active = 1;
  const wmEvent motion = make_event(MOUSEMOVE, KM_NOTHING);
  assert(!WM_narwhal_host_core_input(&c, c.win, &motion));  // focus gain + motion
  const wmEvent typed = make_event(EVT_AKEY, KM_PRESS, "\xc3\xa9", KM_SHIFT | KM_CTRL);
  assert(!WM_narwhal_host_core_input(&c, c.win, &typed));
  assert(!WM_narwhal_host_core_input(&c, c.win, &f24));  // not captured: passes through
  assert(!WM_narwhal_host_core_input(&c, c.win, &f23));  // requests capture
  assert(WM_narwhal_host_core_input(&c, c.win, &f24));   // captured receiver consumes
  assert(!WM_narwhal_host_core_input(&c, c.win, &f23));  // releases
  assert(!WM_narwhal_host_core_input(&c, c.win, &f24));
  const wmEvent enter = make_event(EVT_RETKEY, KM_PRESS, "\r");
  assert(!WM_narwhal_host_core_input(&c, c.win, &enter));  // control text not published
  const wmEvent repeat = make_event(wmEventType(EVT_AKEY + 1), KM_PRESS, "b", 0, WM_EVENT_IS_REPEAT);
  assert(!WM_narwhal_host_core_input(&c, c.win, &repeat));
  const wmEvent unmapped = make_event(EVT_LINEFEEDKEY, KM_PRESS);
  assert(!WM_narwhal_host_core_input(&c, c.win, &unmapped));
  const wmEvent dbl = make_event(RIGHTMOUSE, KM_DBL_CLICK, "", KM_ALT | KM_OSKEY | KM_HYPER);
  assert(!WM_narwhal_host_core_input(&c, c.win, &dbl));
  const wmEvent wheel = make_event(WHEELDOWNMOUSE, KM_PRESS);
  assert(!WM_narwhal_host_core_input(&c, c.win, &wheel));
  const wmEvent invalid = make_event(EVT_AKEY, KM_PRESS, "\xc3\x28");
  assert(!WM_narwhal_host_core_input(&c, c.win, &invalid));  // core refuses, host keeps it
  test_main_thread = false;
  assert(!WM_narwhal_host_core_input(&c, c.win, &f23));
  test_main_thread = true;
  wmWindow other{};
  assert(!WM_narwhal_host_core_input(&c, &other, &f24));
  assert(!WM_narwhal_host_core_input(&c, &other, &f24));  // reported once
  // Capture ends with the window scope: replacement, then the old capture is gone.
  assert(!WM_narwhal_host_core_input(&c, c.win, &f23));
  assert(WM_narwhal_host_core_input(&c, c.win, &f24));
  fake_destructive_boundary();
  assert(!WM_narwhal_host_core_input(&c, c.win, &f24));  // no scope during the gap
  WM_narwhal_host_core_tick(&c);
  assert(!WM_narwhal_host_core_input(&c, c.win, &f24));  // fresh window: not captured
  c.win->active = 0;
  assert(!WM_narwhal_host_core_input(&c, c.win, &motion));  // focus loss + motion
  WM_narwhal_host_core_exit();
  assert(!WM_narwhal_host_core_input(&c, c.win, &f24));
}
extern "C" int32_t narwhal_host_core_service_register(NhCallback, uintptr_t,
                                                   NhCallbackHandle *) noexcept;
extern "C" int32_t narwhal_host_core_service_unregister(NhCallbackHandle) noexcept;
extern "C" int32_t narwhal_host_core_input_register(NhInputCallback, uintptr_t,
                                                    NhCallbackHandle *) noexcept;
extern "C" int32_t narwhal_host_core_input_unregister(NhCallbackHandle) noexcept;
extern "C" int32_t narwhal_host_core_input_capture(NhCallbackHandle) noexcept;
extern "C" int32_t narwhal_host_core_input_release(NhCallbackHandle) noexcept;
static unsigned input_reg_calls = 0, input_reg_captured = 0;
extern "C" uint32_t input_reg_callback(uintptr_t userdata, NhInputEvent event) noexcept
{
  assert(userdata == 99 && test_main_thread);
  ++input_reg_calls;
  if (event.flags & NH_INPUT_FLAG_CAPTURED) {
    ++input_reg_captured;
  }
  if (event.kind == NH_INPUT_KEY && event.value == NH_INPUT_PRESS && event.code == NH_KEY_ENTER) {
    return NH_INPUT_HANDLED;
  }
  return NH_INPUT_PASS;
}
// #216: external native input registration, capture, re-registration and teardown.
static void input_registration_case(bContext &c)
{
  NhCallbackHandle h{};
  assert(narwhal_host_core_input_register(input_reg_callback, 99, nullptr) == NH_MALFORMED);
  assert(narwhal_host_core_input_register(nullptr, 99, &h) == NH_MALFORMED);
  test_main_thread = false;
  assert(narwhal_host_core_input_register(input_reg_callback, 99, &h) == NH_FAILED);
  test_main_thread = true;
  // Default session (no pilot flag): registration starts session lazily.
  unsetenv("NARWHAL_HOST_CORE_PILOT");
  unsetenv("NARWHAL_HOST_CORE_INPUT_PILOT");
  assert(narwhal_host_core_input_register(input_reg_callback, 99, &h) == NH_OK && h.slot != 0);
  // Capture before first tick (no window scope yet) is refused with NH_STALE.
  assert(narwhal_host_core_input_capture(h) == NH_STALE);
  WM_narwhal_host_core_tick(&c);
  assert(narwhal_host_core_input_capture(h) == NH_OK);
  const wmEvent enter = make_event(EVT_RETKEY, KM_PRESS);
  assert(WM_narwhal_host_core_input(&c, c.win, &enter));
  assert(input_reg_calls >= 1 && input_reg_captured >= 1);
  assert(narwhal_host_core_input_release(h) == NH_OK);
  assert(narwhal_host_core_input_release(h) == NH_STALE);
  // Guarded replacement refuses registration/capture with NH_BUSY and drops old captures.
  assert(narwhal_host_core_input_capture(h) == NH_OK);
  assert(WM_narwhal_host_core_invalidate_begin());
  NhCallbackHandle h_busy{};
  assert(narwhal_host_core_input_register(input_reg_callback, 99, &h_busy) == NH_BUSY);
  assert(narwhal_host_core_input_capture(h) == NH_BUSY);
  WM_narwhal_host_core_invalidate_end();
  WM_narwhal_host_core_tick(&c);
  assert(narwhal_host_core_input_release(h) == NH_STALE);
  // Unregister, double-unregister (STALE), then re-register with advancing generation.
  assert(narwhal_host_core_input_unregister(h) == NH_OK);
  assert(narwhal_host_core_input_unregister(h) == NH_STALE);
  NhCallbackHandle h2{};
  assert(narwhal_host_core_input_register(input_reg_callback, 99, &h2) == NH_OK);
  assert(h2.slot == h.slot && h2.generation > h.generation);
  assert(WM_narwhal_host_core_input(&c, c.win, &enter));
  assert(WM_narwhal_host_core_exit());
  assert(narwhal_host_core_input_unregister(h2) == NH_CLOSED);
  assert(narwhal_host_core_input_register(input_reg_callback, 99, &h2) == NH_CLOSED);
  assert(narwhal_host_core_input_capture(h2) == NH_CLOSED);
  assert(narwhal_host_core_input_release(h2) == NH_CLOSED);
  std::fprintf(stderr, "input_reg calls %u captured %u\n", input_reg_calls, input_reg_captured);
}
// Fake Blender halves of the native hooks (wm_narwhal_hooks.cc is compiled only in the
// real tree): a fixed region map, an in-memory clipboard and a recorded attach.
static std::string fake_clipboard[2];
static const NhHostApi *attached_api = nullptr;
static unsigned attach_calls = 0;
void blender::WM_narwhal_hooks_region(const wmWindow *win, const int xy[2],
                                      NarwhalRegionHit &out) noexcept
{
  out = NarwhalRegionHit{};
  if (win && xy[0] >= 10 && xy[1] >= 20 && xy[0] < 110 && xy[1] < 70) {
    out = {NH_AREA_INFO, 2, NH_REGION_MAIN, xy[0] - 10, xy[1] - 20, 100, 50};
  }
}
int32_t blender::WM_narwhal_hooks_clipboard_get(bool primary, uint8_t *buffer, uint32_t capacity,
                                                uint32_t *length) noexcept
{
  const std::string &text = fake_clipboard[primary ? 1 : 0];
  *length = uint32_t(text.size());
  if (text.size() > capacity) { return NH_CAPACITY; }
  if (!text.empty()) { std::memcpy(buffer, text.data(), text.size()); }
  return NH_OK;
}
int32_t blender::WM_narwhal_hooks_clipboard_set(bool primary, const uint8_t *utf8,
                                                uint32_t length) noexcept
{
  if (std::memchr(utf8, 0, length)) { return NH_MALFORMED; }
  fake_clipboard[primary ? 1 : 0].assign(reinterpret_cast<const char *>(utf8), length);
  return NH_OK;
}
unsigned blender::WM_narwhal_hooks_attach(const void *api) noexcept
{
  ++attach_calls;
  attached_api = static_cast<const NhHostApi *>(api);
  return 1;
}
static NhRegionPaintCallback fake_region_painter = nullptr;
extern "C" int32_t WM_narwhal_hooks_region_painter_set(NhRegionPaintCallback callback,
                                                       uintptr_t) noexcept
{
  fake_region_painter = callback;
  return NH_OK;
}
static NhInputEvent hooked_event{};
extern "C" uint32_t hooks_input(uintptr_t userdata, NhInputEvent event) noexcept
{
  assert(userdata == 31);
  hooked_event = event;
  return NH_INPUT_PASS;
}
static unsigned hooks_timer_calls = 0;
extern "C" uint32_t hooks_timer(uintptr_t userdata, NhTimerHandle, uint64_t fired) noexcept
{
  assert(userdata == 32 && test_main_thread && fired == hooks_timer_calls + 1);
  ++hooks_timer_calls;
  return fired == 3 ? NH_TIMER_STOP : NH_TIMER_CONTINUE;
}
// R1-R3: attach hands the services table over once; clipboard, timers and region-aware
// input all work through that table alone.
static void hooks_case(bContext &c)
{
  unsetenv("NARWHAL_HOST_CORE_PILOT");
  WM_narwhal_host_core_tick(&c);
  WM_narwhal_host_core_tick(&c);
  assert(attach_calls == 1 && attached_api != nullptr);
  const NhHostApi &api = *attached_api;
  assert(api.version == NH_HOST_API_VERSION && api.size == sizeof(NhHostApi));
  assert(api.region_painter_set == WM_narwhal_hooks_region_painter_set);
  // Clipboard: round trip, capacity report, refusals.
  const uint8_t text[] = "copy \xE2\x82\xAC";
  assert(api.clipboard_set(NH_CLIPBOARD_SYSTEM, text, sizeof(text) - 1) == NH_OK);
  uint8_t buffer[32];
  uint32_t length = 99;
  assert(api.clipboard_get(NH_CLIPBOARD_SYSTEM, buffer, sizeof(buffer), &length) == NH_OK);
  assert(length == sizeof(text) - 1 && std::memcmp(buffer, text, length) == 0);
  assert(api.clipboard_get(NH_CLIPBOARD_SYSTEM, buffer, 3, &length) == NH_CAPACITY);
  assert(length == sizeof(text) - 1);
  assert(api.clipboard_get(NH_CLIPBOARD_PRIMARY, buffer, sizeof(buffer), &length) == NH_OK);
  assert(length == 0);
  assert(api.clipboard_get(2, buffer, sizeof(buffer), &length) == NH_MALFORMED);
  assert(api.clipboard_get(NH_CLIPBOARD_SYSTEM, nullptr, 4, &length) == NH_MALFORMED);
  assert(api.clipboard_get(NH_CLIPBOARD_SYSTEM, buffer, 4, nullptr) == NH_MALFORMED);
  const uint8_t nul[] = {'a', 0, 'b'};
  assert(api.clipboard_set(NH_CLIPBOARD_SYSTEM, nul, 3) == NH_MALFORMED);
  assert(api.clipboard_set(NH_CLIPBOARD_SYSTEM, nullptr, 2) == NH_MALFORMED);
  assert(api.clipboard_set(NH_CLIPBOARD_SYSTEM, nullptr, 0) == NH_OK);
  test_main_thread = false;
  assert(api.clipboard_set(NH_CLIPBOARD_SYSTEM, text, 1) == NH_BUSY);
  assert(api.clipboard_get(NH_CLIPBOARD_SYSTEM, buffer, sizeof(buffer), &length) == NH_BUSY);
  test_main_thread = true;
  assert(WM_narwhal_host_core_invalidate_begin());
  assert(api.clipboard_set(NH_CLIPBOARD_SYSTEM, text, 1) == NH_BUSY);
  WM_narwhal_host_core_invalidate_end();
  // Input: region-local coordinates reach a receiver registered through the table.
  NhCallbackHandle receiver{};
  assert(api.input_register(hooks_input, 31, &receiver) == NH_OK);
  WM_narwhal_host_core_tick(&c);
  wmEvent press = make_event(LEFTMOUSE, KM_PRESS);
  press.xy[0] = 25;
  press.xy[1] = 33;
  WM_narwhal_host_core_input(&c, c.win, &press);
  assert(hooked_event.kind == NH_INPUT_BUTTON && hooked_event.x == 25);
  assert(hooked_event.area == NH_AREA_INFO && hooked_event.area_index == 2);
  assert(hooked_event.region == NH_REGION_MAIN && hooked_event.region_x == 15 &&
         hooked_event.region_y == 13 && hooked_event.region_width == 100);
  press.xy[0] = 500;
  WM_narwhal_host_core_input(&c, c.win, &press);
  assert(hooked_event.region == NH_REGION_NONE && hooked_event.area == NH_AREA_NONE);
  // Timers: repeat on the tick pump with the real clock, stop on request, cancel.
  NhTimerHandle timer{};
  assert(api.timer_schedule(1, hooks_timer, 32, nullptr) == NH_MALFORMED);
  assert(api.timer_schedule(0, hooks_timer, 32, &timer) == NH_MALFORMED);
  assert(api.timer_schedule(1, hooks_timer, 32, &timer) == NH_OK && timer.slot != 0);
  for (int i = 0; i < 200 && hooks_timer_calls < 3; ++i) {
    std::this_thread::sleep_for(std::chrono::milliseconds(2));
    WM_narwhal_host_core_tick(&c);
  }
  assert(hooks_timer_calls == 3);
  assert(api.timer_cancel(timer) == NH_STALE);  // it stopped itself
  NhTimerHandle slow{};
  assert(api.timer_schedule(60000, hooks_timer, 32, &slow) == NH_OK);
  assert(api.timer_cancel(slow) == NH_OK && api.timer_cancel(slow) == NH_STALE);
  // Redraw: coalesced into one native notifier on the next tick.
  const unsigned redraws_before = redraw_calls;
  assert(api.redraw_request() == NH_OK && api.redraw_request() == NH_OK);
  assert(redraw_calls == redraws_before);
  WM_narwhal_host_core_tick(&c);
  assert(redraw_calls == redraws_before + 1);
  WM_narwhal_host_core_tick(&c);
  assert(redraw_calls == redraws_before + 1);
  test_main_thread = false;
  assert(api.timer_schedule(5, hooks_timer, 32, &slow) == NH_FAILED);
  test_main_thread = true;
  assert(WM_narwhal_host_core_exit());
  assert(api.timer_schedule(5, hooks_timer, 32, &slow) == NH_CLOSED);
  assert(api.clipboard_set(NH_CLIPBOARD_SYSTEM, text, 1) == NH_CLOSED);
  assert(attach_calls == 1);
  std::fprintf(stderr, "hooks ok timer %u\n", hooks_timer_calls);
}
static unsigned service_ticks = 0, service_other = 0;
extern "C" void service_callback(uintptr_t userdata, NhEvent event) noexcept
{
  assert(userdata == 77 && test_main_thread);
  if (event.kind == 1) { ++service_ticks; } else { ++service_other; }
}
// A7: a native service registered through the export receives the pilot tick.
static void service_case(bContext &c)
{
  NhCallbackHandle h{};
  assert(narwhal_host_core_service_register(service_callback, 77, nullptr) == NH_MALFORMED);
  // A7 flip: the session is on by default. Without the probe flag the export
  // registers, the callback receives the tick, and nothing is logged.
  unset_env("NARWHAL_HOST_CORE_PILOT");
  assert(narwhal_host_core_service_register(service_callback, 77, &h) == NH_OK && h.slot != 0);
  WM_narwhal_host_core_tick(&c);
  assert(service_ticks == 1);
  assert(narwhal_host_core_service_unregister(h) == NH_OK);
  service_ticks = 0;
  service_other = 0;
  h = {};
  set_env("NARWHAL_HOST_CORE_PILOT", "1");
  test_main_thread = false;
  assert(narwhal_host_core_service_register(service_callback, 77, &h) == NH_FAILED);
  test_main_thread = true;
  assert(narwhal_host_core_service_register(nullptr, 77, &h) == NH_MALFORMED);
  // Before the first tick: registration creates the pilot session lazily.
  assert(narwhal_host_core_service_register(service_callback, 77, &h) == NH_OK && h.slot != 0);
  for (int i = 0; i < 3; ++i) { WM_narwhal_host_core_tick(&c); }
  assert(service_ticks == 3 && service_other >= 1);
  // Guarded replacement refuses registration without touching existing ones.
  assert(WM_narwhal_host_core_invalidate_begin());
  NhCallbackHandle h2{};
  assert(narwhal_host_core_service_register(service_callback, 77, &h2) == NH_BUSY && h2.slot == 0);
  WM_narwhal_host_core_invalidate_end();
  assert(narwhal_host_core_service_unregister(h) == NH_OK);
  const unsigned before = service_ticks;
  WM_narwhal_host_core_tick(&c);
  assert(service_ticks == before);
  assert(narwhal_host_core_service_unregister(h) == NH_STALE);
  NhCallbackHandle h3{};
  assert(narwhal_host_core_service_register(service_callback, 77, &h3) == NH_OK);
  WM_narwhal_host_core_tick(&c);
  assert(service_ticks == before + 1);
  assert(WM_narwhal_host_core_exit());
  assert(narwhal_host_core_service_unregister(h3) == NH_CLOSED);
  assert(narwhal_host_core_service_register(service_callback, 77, &h3) == NH_CLOSED);
  WM_narwhal_host_core_tick(&c);
  assert(service_ticks == before + 1);
  std::fprintf(stderr, "service ticks %u other %u\n", service_ticks, service_other);
}
static unsigned primary_close_callbacks = 0;
extern "C" void primary_close_observer(uintptr_t userdata, NhEvent) noexcept
{
  assert(userdata == 91 && test_main_thread);
  ++primary_close_callbacks;
}
// Issue #233: primary-window close cancels queued tasks strictly inside close
// before nested WM_exit teardown, and zero callbacks run after teardown.
static void primary_close_case(bContext &c)
{
  NhCallbackHandle svc{};
  assert(narwhal_host_core_service_register(primary_close_observer, 91, &svc) == NH_OK);
  WM_narwhal_host_core_tick(&c);
  const NhSessionHandle session = WM_narwhal_host_core_test_session();
  const NhObjectHandle obj = WM_narwhal_host_core_test_object();
  const NhWindowHandle win = WM_narwhal_host_core_test_window();
  assert(session.slot != 0 && obj.slot != 0 && win.slot != 0);
  const NhTaskResult queued = nh_task_submit(
      session, {NH_ABI_VERSION, sizeof(NhEvent), obj, 2, 0, 4242});
  assert(queued.status == NH_OK);
  assert(nh_task_poll(session, queued.handle).state == NH_TASK_QUEUED);
  assert(nh_redraw_request(session, win) == NH_OK);
  const unsigned callbacks_before_close = primary_close_callbacks;
  assert(callbacks_before_close == 1);
  {
    // Simulate wm_window_close on the primary (last) window: guard invalidates
    // scopes and cancels queued tasks strictly inside close before WM_exit_ex.
    NarwhalHostCoreLifetimeGuard close_guard;
    assert(close_guard);
    assert(nh_task_poll(session, queued.handle).state == NH_TASK_CANCELLED);
    assert(nh_redraw_request(session, win) == NH_STALE);
    assert(nh_tasks_pump(session, 4).completed == 0);
    // Ticks and input during close must not execute any callback.
    WM_narwhal_host_core_tick(&c);
    const wmEvent key = make_event(EVT_AKEY, KM_PRESS, "a");
    assert(!WM_narwhal_host_core_input(&c, c.win, &key));
    assert(primary_close_callbacks == callbacks_before_close);
    // Nested WM_exit_ex inside primary-window close tears down the session.
    assert(WM_narwhal_host_core_exit());
    assert(nh_task_poll(session, queued.handle).status == NH_STALE);
    assert(nh_tasks_pump(session, 1).status == NH_STALE);
  }
  // Post-teardown ticks, inputs, service calls and exit must invoke zero callbacks.
  for (int i = 0; i < 4; ++i) {
    WM_narwhal_host_core_tick(&c);
  }
  const wmEvent key = make_event(EVT_AKEY, KM_PRESS, "a");
  assert(!WM_narwhal_host_core_input(&c, c.win, &key));
  NhCallbackHandle post_svc{};
  assert(narwhal_host_core_service_register(primary_close_observer, 91, &post_svc) == NH_CLOSED);
  assert(narwhal_host_core_service_unregister(svc) == NH_CLOSED);
  assert(WM_narwhal_host_core_exit());
  assert(primary_close_callbacks == callbacks_before_close);
}
int main(int argc, char **argv) {
  wmWindowManager wm{};
  wmWindow win{};
  bContext c{nullptr, &wm, &win, nullptr};
  if (argc == 2 && (std::strcmp(argv[1], "enabled") == 0 || std::strcmp(argv[1], "stress") == 0 || std::strcmp(argv[1], "lifetime") == 0 || std::strcmp(argv[1], "contention") == 0 || std::strcmp(argv[1], "redraw") == 0 || std::strcmp(argv[1], "close_retry") == 0 || std::strcmp(argv[1], "destroy_retry") == 0 || std::strcmp(argv[1], "input") == 0 || std::strcmp(argv[1], "service") == 0 || std::strcmp(argv[1], "primary_close") == 0)) {
    set_env("NARWHAL_HOST_CORE_PILOT", "1");
  } else {
    unset_env("NARWHAL_HOST_CORE_PILOT");
  }
  test_main_thread = false;
  blender::WM_narwhal_host_core_tick(&c);
  blender::WM_narwhal_host_core_exit();
  test_main_thread = true;
#ifndef _WIN32
  if (argc == 2 && (std::strcmp(argv[1], "close_retry") == 0 || std::strcmp(argv[1], "destroy_retry") == 0)) {
    lifecycle_retry_case(c, std::strcmp(argv[1], "destroy_retry") == 0);
    return 0;
  }
#endif
  if (argc == 2 && std::strcmp(argv[1], "default") == 0) {
    // A3: no probe flag at all. The session must still start on the first main tick.
    for (int i = 0; i < 3; ++i) { blender::WM_narwhal_host_core_tick(&c); }
    assert(blender::WM_narwhal_host_core_exit());
    return 0;
  }
  if (argc == 2 && std::strcmp(argv[1], "service") == 0) {
    service_case(c);
    return 0;
  }
  if (argc == 2 && std::strcmp(argv[1], "hooks") == 0) {
    hooks_case(c);
    return 0;
  }
  if (argc == 2 && std::strcmp(argv[1], "input_reg") == 0) {
    input_registration_case(c);
    return 0;
  }
  if (argc == 2 && std::strcmp(argv[1], "primary_close") == 0) {
    primary_close_case(c);
    return 0;
  }
  if (argc == 2 && std::strcmp(argv[1], "input") == 0) {
    input_case(c);
    return 0;
  }
  if (argc == 2 && std::strcmp(argv[1], "redraw") == 0) {
    redraw_case(c);
    return 0;
  }
#ifndef _WIN32
  if (argc == 2 && std::strcmp(argv[1], "contention") == 0) {
    contention_case(c);
    return 0;
  }
#endif
  if (argc == 2 && std::strcmp(argv[1], "lifetime") == 0) {
    lifetime_case(c, wm);
    return 0;
  }
  blender::WM_narwhal_host_core_tick(&c);
  blender::WM_narwhal_host_core_tick(&c);
  wm.runtime = &wm;
  blender::WM_narwhal_host_core_tick(&c);
  if (argc == 2 && std::strcmp(argv[1], "stress") == 0) {
    int identities[40]{};
    for (int &identity : identities) {
      wm.runtime = &identity;
      blender::WM_narwhal_host_core_tick(&c);
    }
  }
  blender::WM_narwhal_host_core_exit();
  blender::WM_narwhal_host_core_tick(&c);
  blender::WM_narwhal_host_core_exit();
}
