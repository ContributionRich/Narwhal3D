/* SPDX-License-Identifier: GPL-2.0-or-later */
#include "WM_narwhal_host_core.hh"
#include "narwhal_host_core_abi.h"
#include "BKE_context.hh"
#include "BLI_threads.h"
#include "DNA_windowmanager_types.h"
#include "WM_api.hh"
#include "WM_types.hh"
#include <array>
#include <chrono>
#include <cstddef>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <type_traits>
#include <thread>

static_assert(sizeof(NhConfig) == 16 && alignof(NhConfig) == alignof(uint64_t));
static_assert(sizeof(NhEvent) == 32 && offsetof(NhEvent, object) == 8 &&
              offsetof(NhEvent, kind) == 16 && offsetof(NhEvent, payload) == 24);
static_assert(sizeof(NhSessionHandle) == 8 && sizeof(NhObjectHandle) == 8 &&
              sizeof(NhCallbackHandle) == 8);
static_assert(sizeof(NhSessionResult) == 12 && sizeof(NhObjectResult) == 12 &&
              sizeof(NhCallbackResult) == 12);
static_assert(offsetof(NhSessionResult, handle) == 4 &&
              offsetof(NhObjectResult, handle) == 4 && offsetof(NhCallbackResult, handle) == 4);
static_assert(std::is_standard_layout_v<NhEvent>);
static_assert(sizeof(NhTaskHandle) == 8 && sizeof(NhTaskResult) == 12 &&
              offsetof(NhTaskResult, handle) == 4);
static_assert(sizeof(NhTaskReceipt) == 8 && sizeof(NhPumpResult) == 8);
static_assert(sizeof(NhDocumentHandle) == 8 && sizeof(NhWindowHandle) == 8 &&
              sizeof(NhDocumentResult) == 12 && sizeof(NhWindowResult) == 12 &&
              sizeof(NhRedrawResult) == 8);
static_assert(sizeof(NhInputEvent) == 92 && offsetof(NhInputEvent, window) == 8 &&
              offsetof(NhInputEvent, kind) == 16 && offsetof(NhInputEvent, x) == 40 &&
              offsetof(NhInputEvent, text) == 52 && offsetof(NhInputEvent, area) == 60 &&
              offsetof(NhInputEvent, region_x) == 72 && offsetof(NhInputEvent, reserved) == 88);
static_assert(sizeof(NhRegionPaintRequest) == 32 && offsetof(NhRegionPaintRequest, height) == 24);
static_assert(sizeof(NhTimerHandle) == 8 && sizeof(NhTimerResult) == 12);
static_assert(sizeof(NhInputResult) == 12);

namespace blender {
namespace {
// NARWHAL_HOST_CORE_PILOT_V1 (provenance marker): the default host-core session.
constexpr const char *provenance = "NARWHAL_HOST_CORE_PILOT_V1";
struct Pilot {
  NhSessionHandle session{};
  NhObjectHandle object{};
  NhCallbackHandle callback{};
  NhTaskHandle pending{};
  NhDocumentHandle document{};
  NhWindowHandle window{};
  wmWindowManager *redraw_manager = nullptr;
  wmWindow *redraw_window = nullptr;
  bool redraw_requested = false;
  uint64_t task_events = 0;
  std::array<uintptr_t, 6> identities{};
  uint64_t ticks = 0;
  unsigned markers = 0;
  unsigned invalidation_depth = 0;
  bool active = false;
  bool stopped = false;
  bool attached = false;
  bool native_redraw = false;
};
Pilot pilot;
uint64_t now_ms() noexcept
{
  return uint64_t(std::chrono::duration_cast<std::chrono::milliseconds>(
                      std::chrono::steady_clock::now().time_since_epoch())
                      .count());
}
const NhHostApi *host_api() noexcept;
bool pilot_enabled() noexcept;
namespace input {
void reset() noexcept;
}
void marker(const char *phase, int status, uint64_t value) noexcept
{
  // Diagnostics belong to the qualification probe only; the default session is silent.
  if (!pilot_enabled()) {
    return;
  }
  // Bounded over the entire process, including errors and invalidations.
  if (pilot.markers >= 16 ||
      (pilot.markers >= 15 && std::strcmp(phase, "teardown") != 0)) {
    return;
  }
  ++pilot.markers;
  {
    std::fprintf(stderr,
                 "NARWHAL_HOST_CORE {\"schema\":1,\"phase\":\"%s\",\"status\":%d,"
                 "\"value\":%llu,\"source\":\"%s\"}\n",
                 phase, status, static_cast<unsigned long long>(value), provenance);
    std::fflush(stderr);
  }
}
extern "C" void receive(uintptr_t userdata, NhEvent event) noexcept
{
  try {
    if (!BLI_thread_is_main() || userdata != 0) {
      marker("callback_error", NH_FAILED, 0);
      return;
    }
    // Only scalar values enter Rust or return here. No Blender pointer is borrowed.
    if (event.kind == 2) {
      if (++pilot.task_events == 1) {
        marker("task_event", NH_OK, event.payload);
      }
    }
    else if (event.payload <= 3) {
      marker("event", NH_OK, event.payload);
    }
  }
  catch (...) {
    marker("callback_exception", NH_FAILED, 0);
  }
}
extern "C" int redraw(uintptr_t userdata, NhWindowHandle window) noexcept
{
  try {
    if (!BLI_thread_is_main() || userdata != 0 || !pilot.redraw_manager ||
        !pilot.redraw_window || window.slot != pilot.window.slot ||
        window.generation != pilot.window.generation) {
      return NH_FAILED;
    }
    // Native screen listener handles NC_WINDOW by setting screen->do_draw.
    // Only C++ owns the borrowed pointers, for this synchronous fenced call.
    WM_event_add_notifier_ex(pilot.redraw_manager, pilot.redraw_window, NC_WINDOW, nullptr);
    marker("redraw_delivered", NH_OK, 1);
    return NH_OK;
  }
  catch (...) {
    return NH_FAILED;
  }
}
int invalidate_scopes() noexcept
{
  if (pilot.object.slot != 0) {
    const int status = nh_object_invalidate(pilot.session, pilot.object);
    if (status != NH_OK) { return status; }
    pilot.object = {};
    pilot.identities = {};
  }
  if (pilot.document.slot != 0) {
    const int status = nh_document_invalidate(pilot.session, pilot.document);
    if (status != NH_OK) { return status; }
    pilot.document = {};
    pilot.window = {};
  }
  return NH_OK;
}
bool release_terminal() noexcept
{
  if (pilot.pending.slot == 0) {
    return true;
  }
  const NhTaskReceipt receipt = nh_task_poll(pilot.session, pilot.pending);
  if (receipt.status != NH_OK ||
      (receipt.state != NH_TASK_COMPLETED && receipt.state != NH_TASK_CANCELLED)) {
    return false;
  }
  if (nh_task_release(pilot.session, pilot.pending) != NH_OK) {
    return false; // Retry cleanup next tick; never replay a completed task.
  }
  pilot.pending = {};
  if (receipt.state == NH_TASK_CANCELLED) {
    marker("queue_cancelled", NH_OK, receipt.state);
  }
  return true;
}
// A3/A7 flip (OURS): the host-core session is the application's session and runs by
// default. NARWHAL_HOST_CORE_PILOT=1 now only adds the qualification PROBE: markers, the
// scalar observer, the task-queue exercise and the redraw producer.
bool pilot_enabled() noexcept
{
  const char *enabled = std::getenv("NARWHAL_HOST_CORE_PILOT");
  return enabled && std::strcmp(enabled, "1") == 0;
}
int ensure_session() noexcept
{
  if (pilot.active) {
    return NH_OK;
  }
  const NhSessionResult s = nh_session_create({NH_ABI_VERSION, sizeof(NhConfig), 0});
  if (s.status != NH_OK) {
    marker("init", s.status, 0);
    return s.status;
  }
  pilot.session = s.handle;
  pilot.active = true;
  // A3 (OURS): one always-on activation line, decided here where the session starts,
  // so an actual-host run can tell "on by default" from "opted in". Separate prefix:
  // the probe's bounded marker stream stays silent in the default mode.
  std::fprintf(stderr,
               "NARWHAL_HOST_CORE_SESSION {\"schema\":1,\"mode\":\"%s\",\"source\":\"%s\"}\n",
               pilot_enabled() ? "pilot" : "default", provenance);
  std::fflush(stderr);
  return NH_OK;
}
bool teardown() noexcept
{
  if (!pilot.active) {
    return true;
  }
  // Destroy is the drain fence for both object and callback. On failure retain
  // state; callback code and userdata (zero) have process lifetime regardless.
  const int closed = nh_tasks_close(pilot.session);
  if (closed != NH_OK) {
    marker("queue_close_error", closed, pilot.ticks);
    return false;
  }
  if (pilot.pending.slot != 0) {
    const NhTaskReceipt receipt = nh_task_poll(pilot.session, pilot.pending);
    if (receipt.status == NH_OK) {
      marker("queue_closed", NH_OK, receipt.state);
    }
    // Receipt observation is diagnostic only. Destroy drains all terminal receipts,
    // including a completed receipt whose earlier release met transient contention.
  }
  const int status = nh_session_destroy(pilot.session);
  marker("teardown", status, pilot.ticks);
  if (status == NH_OK) {
    pilot.active = false;
    pilot.identities = {};
    pilot.object = {};
    pilot.pending = {};
    pilot.document = {};
    pilot.window = {};
    pilot.callback = {};
    input::reset();
  }
  return status == NH_OK;
}
namespace input {
// OURS: input pilot scaffolding. One pass-through observer and one capture receiver.
// F23 press toggles capture; the receiver consumes F24 press only while CAPTURED.
struct State {
  NhCallbackHandle observer{};
  NhCallbackHandle receiver{};
  NhWindowHandle captured{};
  NhWindowHandle scope{};
  bool capture_requested = false;
  bool release_requested = false;
  bool focus_known = false;
  char last_active = 0;
  unsigned markers = 0;
  bool unscoped_reported = false;
};
State state;
void reset() noexcept
{
  state.observer = {};
  state.receiver = {};
  state.captured = {};
  state.scope = {};
  state.capture_requested = false;
  state.release_requested = false;
  state.focus_known = false;
  state.last_active = 0;
}
bool enabled() noexcept;
void emit(const char *phase, int status, const NhInputEvent &e, uint32_t handled) noexcept
{
  if (!enabled() && !pilot_enabled()) {
    return; // Probe diagnostics only.
  }
  // Separate bounded budget: the lifetime pilot's 16 markers are unaffected.
  if (state.markers >= 32) {
    return;
  }
  ++state.markers;
  char text[2 * NH_INPUT_TEXT_BYTES + 1] = {};
  for (uint32_t i = 0; i < e.text_len && i < NH_INPUT_TEXT_BYTES; ++i) {
    std::snprintf(text + 2 * i, 3, "%02x", static_cast<unsigned>(e.text[i]));
  }
  std::fprintf(stderr,
               "NARWHAL_HOST_CORE_INPUT {\"schema\":1,\"phase\":\"%s\",\"status\":%d,"
               "\"kind\":%u,\"value\":%u,\"code\":%u,\"host_code\":%u,\"modifiers\":%u,"
               "\"flags\":%u,\"x\":%d,\"y\":%d,\"text\":\"%s\",\"handled\":%u,"
               "\"source\":\"%s\"}\n",
               phase, status, e.kind, e.value, e.code, e.host_code, e.modifiers, e.flags,
               e.x, e.y, text, handled, provenance);
  std::fflush(stderr);
}
extern "C" uint32_t observe(uintptr_t userdata, NhInputEvent e) noexcept
{
  try {
    if (!BLI_thread_is_main() || userdata != 1) {
      return NH_INPUT_PASS;
    }
    emit("input", NH_OK, e, 0);
    if (e.kind == NH_INPUT_KEY && e.value == NH_INPUT_PRESS && e.code == NH_KEY_F1 + 22) {
      // Same-session mutation inside delivery is BUSY by contract: request it here,
      // perform it after dispatch returns.
      if (state.captured.slot == 0) { state.capture_requested = true; }
      else { state.release_requested = true; }
    }
    return NH_INPUT_PASS;
  }
  catch (...) {
    return NH_INPUT_PASS;
  }
}
extern "C" uint32_t receive_captured(uintptr_t userdata, NhInputEvent e) noexcept
{
  try {
    if (!BLI_thread_is_main() || userdata != 2) {
      return NH_INPUT_PASS;
    }
    if ((e.flags & NH_INPUT_FLAG_CAPTURED) && e.kind == NH_INPUT_KEY &&
        e.value == NH_INPUT_PRESS && e.code == NH_KEY_F24)
    {
      emit("input_consumed", NH_OK, e, 1);
      return NH_INPUT_HANDLED;
    }
    return NH_INPUT_PASS;
  }
  catch (...) {
    return NH_INPUT_PASS;
  }
}
uint32_t key_code(wmEventType type) noexcept
{
  if (type >= EVT_AKEY && type <= EVT_ZKEY) { return 'A' + uint32_t(type - EVT_AKEY); }
  if (type >= EVT_ZEROKEY && type <= EVT_NINEKEY) { return '0' + uint32_t(type - EVT_ZEROKEY); }
  if (type >= EVT_F1KEY && type <= EVT_F24KEY) { return NH_KEY_F1 + uint32_t(type - EVT_F1KEY); }
  if (type >= EVT_PAD0 && type <= EVT_PAD9) { return NH_KEY_PAD_FIRST + uint32_t(type - EVT_PAD0); }
  switch (type) {
    case EVT_SPACEKEY: return ' ';
    case EVT_SEMICOLONKEY: return ';';
    case EVT_PERIODKEY: return '.';
    case EVT_COMMAKEY: return ',';
    case EVT_QUOTEKEY: return '\'';
    case EVT_ACCENTGRAVEKEY: return '`';
    case EVT_MINUSKEY: return '-';
    case EVT_PLUSKEY: return '+';
    case EVT_SLASHKEY: return '/';
    case EVT_BACKSLASHKEY: return '\\';
    case EVT_EQUALKEY: return '=';
    case EVT_LEFTBRACKETKEY: return '[';
    case EVT_RIGHTBRACKETKEY: return ']';
    case EVT_ESCKEY: return NH_KEY_ESCAPE;
    case EVT_RETKEY: return NH_KEY_ENTER;
    case EVT_TABKEY: return NH_KEY_TAB;
    case EVT_BACKSPACEKEY: return NH_KEY_BACKSPACE;
    case EVT_DELKEY: return NH_KEY_DELETE;
    case EVT_INSERTKEY: return NH_KEY_INSERT;
    case EVT_HOMEKEY: return NH_KEY_HOME;
    case EVT_ENDKEY: return NH_KEY_END;
    case EVT_PAGEUPKEY: return NH_KEY_PAGE_UP;
    case EVT_PAGEDOWNKEY: return NH_KEY_PAGE_DOWN;
    case EVT_LEFTARROWKEY: return NH_KEY_LEFT;
    case EVT_RIGHTARROWKEY: return NH_KEY_RIGHT;
    case EVT_UPARROWKEY: return NH_KEY_UP;
    case EVT_DOWNARROWKEY: return NH_KEY_DOWN;
    case EVT_LEFTSHIFTKEY: return NH_KEY_MODIFIER_FIRST + 0;
    case EVT_RIGHTSHIFTKEY: return NH_KEY_MODIFIER_FIRST + 1;
    case EVT_LEFTCTRLKEY: return NH_KEY_MODIFIER_FIRST + 2;
    case EVT_RIGHTCTRLKEY: return NH_KEY_MODIFIER_FIRST + 3;
    case EVT_LEFTALTKEY: return NH_KEY_MODIFIER_FIRST + 4;
    case EVT_RIGHTALTKEY: return NH_KEY_MODIFIER_FIRST + 5;
    case EVT_OSKEY: return NH_KEY_MODIFIER_FIRST + 6;
    case EVT_HYPER: return NH_KEY_MODIFIER_FIRST + 7;
    case EVT_PADPERIOD: return NH_KEY_PAD_FIRST + 10;
    case EVT_PADSLASHKEY: return NH_KEY_PAD_FIRST + 11;
    case EVT_PADASTERKEY: return NH_KEY_PAD_FIRST + 12;
    case EVT_PADMINUS: return NH_KEY_PAD_FIRST + 13;
    case EVT_PADPLUSKEY: return NH_KEY_PAD_FIRST + 14;
    case EVT_PADENTER: return NH_KEY_PAD_FIRST + 15;
    default: return NH_KEY_UNMAPPED; // Delivered with host_code; never guessed.
  }
}
uint32_t modifiers(wmEventModifierFlag m) noexcept
{
  return ((m & KM_SHIFT) ? NH_MOD_SHIFT : 0u) | ((m & KM_CTRL) ? NH_MOD_CTRL : 0u) |
         ((m & KM_ALT) ? NH_MOD_ALT : 0u) | ((m & KM_OSKEY) ? NH_MOD_META : 0u) |
         ((m & KM_HYPER) ? NH_MOD_HYPER : 0u);
}
// Translate one host event. False: not an input the service publishes (timers,
// window/drag/IME/NDOF/trackpad events), left entirely to the host.
bool normalize(const wmEvent &event, NhWindowHandle window, NhInputEvent &out) noexcept
{
  out = NhInputEvent{};
  out.version = NH_ABI_VERSION;
  out.size = sizeof(NhInputEvent);
  out.window = window;
  out.host_code = uint32_t(uint16_t(event.type));
  out.modifiers = modifiers(event.modifier);
  out.x = event.xy[0];
  out.y = event.xy[1];
  const wmEventType t = event.type;
  if (t == MOUSEMOVE || t == INBETWEEN_MOUSEMOVE) {
    out.kind = NH_INPUT_MOTION;
    out.value = NH_INPUT_NONE;
    return true;
  }
  uint32_t button = 0;
  switch (t) {
    case LEFTMOUSE: button = 1; break;
    case MIDDLEMOUSE: button = 2; break;
    case RIGHTMOUSE: button = 3; break;
    case BUTTON4MOUSE: button = 4; break;
    case BUTTON5MOUSE: button = 5; break;
    case BUTTON6MOUSE: button = 6; break;
    case BUTTON7MOUSE: button = 7; break;
    default: break;
  }
  if (button != 0) {
    out.kind = NH_INPUT_BUTTON;
    out.code = button;
    out.value = event.val == KM_PRESS     ? NH_INPUT_PRESS :
                event.val == KM_RELEASE   ? NH_INPUT_RELEASE :
                event.val == KM_DBL_CLICK ? NH_INPUT_DOUBLE : 0u;
    return out.value != 0;
  }
  uint32_t wheel = 0;
  switch (t) {
    case WHEELUPMOUSE: wheel = 1; break;
    case WHEELDOWNMOUSE: wheel = 2; break;
    case WHEELLEFTMOUSE: wheel = 3; break;
    case WHEELRIGHTMOUSE: wheel = 4; break;
    default: break;
  }
  if (wheel != 0) {
    out.kind = NH_INPUT_WHEEL;
    out.code = wheel;
    out.value = NH_INPUT_PRESS;
    return event.val == KM_PRESS;
  }
  const bool keyboard = (t >= EVT_ZEROKEY && t <= EVT_RIGHTBRACKETKEY) ||
                        (t >= EVT_F1KEY && t <= EVT_F24KEY);
  if (!keyboard) {
    return false;
  }
  out.kind = NH_INPUT_KEY;
  out.code = key_code(t);
  if (event.val == KM_PRESS) {
    out.value = (event.flag & WM_EVENT_IS_REPEAT) ? NH_INPUT_REPEAT : NH_INPUT_PRESS;
  }
  else if (event.val == KM_RELEASE) {
    out.value = NH_INPUT_RELEASE;
  }
  else {
    return false;
  }
  // Raw UTF-8 bytes; the core validates them (one non-control scalar) and refuses
  // anything else rather than this shim guessing at decoding.
  const unsigned char first = static_cast<unsigned char>(event.utf8_buf[0]);
  if (out.value != NH_INPUT_RELEASE && first >= 0x20 && first != 0x7f) {
    size_t len = 0;
    while (len < sizeof(event.utf8_buf) && event.utf8_buf[len] != '\0') { ++len; }
    std::memcpy(out.text, event.utf8_buf, len);
    out.text_len = uint32_t(len);
  }
  return true;
}
// Publication is the default (A3 flip). This flag only adds the input PROBE: the
// pass-through observer, the F23/F24 capture receiver and its markers.
bool enabled() noexcept
{
  const char *flag = std::getenv("NARWHAL_HOST_CORE_INPUT_PILOT");
  return flag && std::strcmp(flag, "1") == 0;
}
NhInputResult deliver(const NhInputEvent &e) noexcept
{
  const NhInputResult r = nh_input_dispatch(pilot.session, e);
  if (r.status != NH_OK) {
    emit("input_error", r.status, e, r.handled);
  }
  if (state.capture_requested) {
    state.capture_requested = false;
    const int status = nh_input_capture(pilot.session, pilot.window, state.receiver);
    if (status == NH_OK) { state.captured = pilot.window; }
    emit("input_capture", status, e, 0);
  }
  if (state.release_requested) {
    state.release_requested = false;
    const int status = nh_input_release(pilot.session, pilot.window, state.receiver);
    state.captured = {};
    emit("input_release", status, e, 0);
  }
  return r;
}
}  // namespace input
}
bool WM_narwhal_host_core_invalidate_begin() noexcept
{
  try {
    if (!BLI_thread_is_main()) {
      return false;
    }
    if (pilot.invalidation_depth == std::numeric_limits<unsigned>::max()) {
      return false;
    }
    if (pilot.active && (pilot.object.slot != 0 || pilot.document.slot != 0)) {
      const int status = invalidate_scopes();
      if (status != NH_OK) {
        marker("invalidate_refused", status, pilot.ticks);
        return false; // Retain partial invalidation progress; forbid host resource release.
      }
      // Each successful invalidation was recorded before retryable cleanup.
      release_terminal();
      marker("invalidate", NH_OK, pilot.ticks);
    }
    ++pilot.invalidation_depth;
    return true;
  }
  catch (...) {
    marker("invalidate_exception", NH_FAILED, 0);
    return false;
  }
}
void WM_narwhal_host_core_invalidate_end() noexcept
{
  if (!BLI_thread_is_main()) {
    return;
  }
  if (pilot.invalidation_depth != 0) {
    --pilot.invalidation_depth;
  }
}
#ifdef NARWHAL_HOST_CORE_TESTING
NhSessionHandle WM_narwhal_host_core_test_session() noexcept { return pilot.session; }
NhObjectHandle WM_narwhal_host_core_test_object() noexcept { return pilot.object; }
NhDocumentHandle WM_narwhal_host_core_test_document() noexcept { return pilot.document; }
NhWindowHandle WM_narwhal_host_core_test_window() noexcept { return pilot.window; }
#endif
void WM_narwhal_host_core_tick(bContext *C) noexcept
{
  try {
    // Check thread before accessing even process-local pilot state.
    if (!BLI_thread_is_main()) {
      return;
    }
    if (pilot.stopped) {
      teardown(); // Nonblocking drain retry after transient contention.
      return;
    }
    if (pilot.invalidation_depth != 0 || !C) {
      return;
    }
    if (ensure_session() != NH_OK) {
      return;
    }
    const bool probe = pilot_enabled();
    if (probe && pilot.callback.slot == 0) {
      const NhCallbackResult cb = nh_callback_register(pilot.session, receive, 0);
      if (cb.status != NH_OK) {
        marker("init", cb.status, 0);
        return; // Retain the allocated session and retry registration next tick.
      }
      pilot.callback = cb.handle;
      marker("init", NH_OK, 0);
    }
    wmWindowManager *wm = CTX_wm_manager(C);
    wmWindow *win = CTX_wm_window(C);
    // The WM main-loop context may have no active window outside handlers.
    // Resolve a live native list entry on the owning thread, never a saved address.
    if (!win && wm) { win = static_cast<wmWindow *>(wm->windows.first); }
    // Integer identity tokens are compared only; never reconstructed/dereferenced.
    // Supplemental polling only: explicit guarded file/window boundaries invalidate
    // even if every identity is reused or changes and reverts between ticks.
    const std::array<uintptr_t, 6> current = {
        reinterpret_cast<uintptr_t>(CTX_data_main(C)),
        reinterpret_cast<uintptr_t>(wm), reinterpret_cast<uintptr_t>(win),
        reinterpret_cast<uintptr_t>(CTX_data_scene(C)),
        reinterpret_cast<uintptr_t>(wm ? wm->runtime : nullptr),
        reinterpret_cast<uintptr_t>(win ? win->runtime : nullptr)};
    if (current != pilot.identities || pilot.object.slot == 0) {
      if (pilot.object.slot != 0 || pilot.document.slot != 0) {
        const int status = invalidate_scopes();
        if (status != NH_OK) {
          marker("invalidate_error", status, pilot.ticks);
          return; // Never dispatch an old handle after an observed identity change.
        }
        marker("invalidate", NH_OK, pilot.ticks);
      }
      if (!release_terminal()) {
        return;
      }
      const NhObjectResult object = nh_object_create(pilot.session);
      if (object.status != NH_OK) {
        marker("object_error", object.status, pilot.ticks);
        return;
      }
      pilot.object = object.handle;
      pilot.identities = current;
    }
    if (!wm || !win) { return; }
    if (pilot.document.slot == 0) {
      const NhDocumentResult document = nh_document_create(pilot.session);
      if (document.status != NH_OK) { return; }
      pilot.document = document.handle;
    }
    if (pilot.window.slot == 0) {
      const NhWindowResult window = nh_window_create(pilot.session, pilot.document);
      if (window.status != NH_OK) { return; }
      pilot.window = window.handle;
    }
    // R2: in-process native libraries attach once, natively, when the first window
    // scope exists; they register their own receivers through the services table.
    if (!pilot.attached) {
      pilot.attached = true;
      WM_narwhal_hooks_attach(host_api());
    }
    // OURS: kind 1 is a pilot tick; payload is a counter, not Blender event semantics.
    const NhEvent event{NH_ABI_VERSION, sizeof(NhEvent), pilot.object, 1, 0, ++pilot.ticks};
    const int status = nh_dispatch(pilot.session, event);
    if (status != NH_OK) {
      marker("dispatch_error", status, pilot.ticks);
      return;
    }
    // H4: repeating native timers run on this same main-loop pump.
    const NhPumpResult timers = nh_timers_pump(pilot.session, now_ms());
    if (timers.status != NH_OK) {
      marker("timer_error", timers.status, pilot.ticks);
    }
    // R2: a repaint requested by an attached library (coalesced, this window only).
    if (pilot.native_redraw) {
      pilot.native_redraw = false;
      WM_event_add_notifier_ex(wm, win, NC_WINDOW, nullptr);
    }
    if (!probe) {
      return; // The default session: scopes, tick and input; no probe exercise.
    }
    // Main-thread native scheduling pilot. Leave one task pending between ticks
    // so file/window replacement exercises cancellation before resource release.
    if (pilot.pending.slot != 0) {
      const NhTaskReceipt receipt = nh_task_poll(pilot.session, pilot.pending);
      if (receipt.status != NH_OK) {
        return;
      }
      if (receipt.state == NH_TASK_QUEUED) {
        const NhPumpResult pumped = nh_tasks_pump(pilot.session, 1);
        if (pumped.status != NH_OK) {
          return;
        }
      }
      if (!release_terminal()) {
        return;
      }
    }
    const NhEvent queued{NH_ABI_VERSION, sizeof(NhEvent), pilot.object, 2, 0, pilot.ticks};
    const NhTaskResult submitted = nh_task_submit(pilot.session, queued);
    if (submitted.status != NH_OK) {
      marker("queue_submit_error", submitted.status, pilot.ticks);
      return;
    }
    pilot.pending = submitted.handle;
    const char *redraw_enabled = std::getenv("NARWHAL_HOST_CORE_REDRAW_PILOT");
    if (redraw_enabled && std::strcmp(redraw_enabled, "1") == 0 && !pilot.redraw_requested) {
      const NhSessionHandle session = pilot.session;
      const NhWindowHandle window = pilot.window;
      int request_status = NH_OK;
      std::thread producer([session, window, &request_status]() {
        for (unsigned i = 0; i < 32; ++i) {
          request_status = nh_redraw_request(session, window);
          if (request_status != NH_OK) { break; }
        }
      });
      producer.join();
      if (request_status != NH_OK) { return; }
      pilot.redraw_requested = true;
      marker("redraw_requested", NH_OK, 32);
    }
    pilot.redraw_manager = wm;
    pilot.redraw_window = win;
    const NhRedrawResult drawn = nh_redraw_dispatch(pilot.session, pilot.window, redraw, 0);
    pilot.redraw_manager = nullptr;
    pilot.redraw_window = nullptr;
    if (drawn.status != NH_OK) { marker("redraw_error", drawn.status, 0); }
  }
  catch (...) {
    marker("tick_exception", NH_FAILED, 0);
  }
}
bool WM_narwhal_host_core_input(bContext *C, wmWindow *win, const wmEvent *event) noexcept
{
  try {
    if (!BLI_thread_is_main() || !C || !win || !event) {
      return false;
    }
    if (!pilot.active || pilot.stopped || pilot.invalidation_depth != 0) {
      return false;
    }
    if (pilot.window.slot == 0 || pilot.object.slot == 0) {
      return false;
    }
    // One tracked window scope (the tick's window identity token, compared only).
    if (reinterpret_cast<uintptr_t>(win) != pilot.identities[2]) {
      if (!input::state.unscoped_reported) {
        input::state.unscoped_reported = true;
        NhInputEvent none{};
        input::emit("input_unscoped", NH_STALE, none, 0);
      }
      return false;
    }
    if (input::enabled() && input::state.observer.slot == 0) {
      const NhCallbackResult r = nh_input_register(pilot.session, input::observe, 1);
      if (r.status != NH_OK) { return false; }  // Retry on a later event.
      input::state.observer = r.handle;
    }
    if (input::enabled() && input::state.receiver.slot == 0) {
      const NhCallbackResult r = nh_input_register(pilot.session, input::receive_captured, 2);
      if (r.status != NH_OK) { return false; }
      input::state.receiver = r.handle;
    }
    if (input::state.scope.slot != pilot.window.slot ||
        input::state.scope.generation != pilot.window.generation)
    {
      // New window scope: the core already ended any capture and focus of the old one.
      input::state.scope = pilot.window;
      input::state.captured = {};
      input::state.focus_known = false;
    }
    // Focus is observed from the native window state, not from a queued event:
    // activation queues only a motion event, deactivation may be filtered.
    if (!input::state.focus_known || win->active != input::state.last_active) {
      if (input::state.focus_known || win->active) {
        NhInputEvent focus{};
        focus.version = NH_ABI_VERSION;
        focus.size = sizeof(NhInputEvent);
        focus.window = pilot.window;
        focus.kind = NH_INPUT_FOCUS;
        focus.value = win->active ? NH_INPUT_PRESS : NH_INPUT_RELEASE;
        focus.x = event->xy[0];
        focus.y = event->xy[1];
        input::deliver(focus);
      }
      input::state.focus_known = true;
      input::state.last_active = win->active;
    }
    NhInputEvent normalized;
    if (!input::normalize(*event, pilot.window, normalized)) {
      return false;
    }
    // H1: the area/region under the pointer, so receivers need no layout from elsewhere.
    NarwhalRegionHit hit;
    WM_narwhal_hooks_region(win, event->xy, hit);
    normalized.area = hit.area;
    normalized.area_index = hit.area_index;
    normalized.region = hit.region;
    normalized.region_x = hit.x;
    normalized.region_y = hit.y;
    normalized.region_width = hit.width;
    normalized.region_height = hit.height;
    return input::deliver(normalized).handled == 1;
  }
  catch (...) {
    marker("input_exception", NH_FAILED, 0);
    return false;
  }
}
bool WM_narwhal_host_core_exit() noexcept
{
  try {
    if (!BLI_thread_is_main()) {
      return false;
    }
    pilot.stopped = true;
    return teardown();
  }
  catch (...) {
    marker("exit_exception", NH_FAILED, 0);
    return false;
  }
}
}

// A7 native servicing export (OURS). Registers one native callback on the pilot
// session; it then receives the scalar tick (kind 1) dispatched every
// wm_event_do_handlers iteration, under the session's in-flight fence. Main thread
// only, on by default (A7 flip), refused during shutdown and guarded replacement. No
// Python object or Blender pointer crosses this boundary. Exported through the
// Unix version script; not qualified on Windows.
#if defined(__GNUC__)
#  define NARWHAL_HOST_CORE_EXPORT __attribute__((visibility("default")))
#else
#  define NARWHAL_HOST_CORE_EXPORT
#endif
extern "C" {
NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_service_register(NhCallback, uintptr_t,
                                                                    NhCallbackHandle *) noexcept;
NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_service_unregister(NhCallbackHandle) noexcept;
NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_input_register(NhInputCallback, uintptr_t,
                                                                  NhCallbackHandle *) noexcept;
NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_input_unregister(NhCallbackHandle) noexcept;
NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_input_capture(NhCallbackHandle) noexcept;
NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_input_release(NhCallbackHandle) noexcept;
NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_clipboard_get(uint32_t, uint8_t *, uint32_t,
                                                                 uint32_t *) noexcept;
NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_clipboard_set(uint32_t, const uint8_t *,
                                                                 uint32_t) noexcept;
NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_timer_schedule(uint32_t, NhTimerCallback,
                                                                  uintptr_t,
                                                                  NhTimerHandle *) noexcept;
NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_timer_cancel(NhTimerHandle) noexcept;
NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_redraw_request() noexcept;
}
extern "C" NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_service_register(
    NhCallback callback, uintptr_t userdata, NhCallbackHandle *out) noexcept
{
  using namespace blender;
  try {
    if (!out) {
      return NH_MALFORMED;
    }
    *out = {};
    if (!BLI_thread_is_main()) {
      return NH_FAILED;
    }
    if (!callback) {
      return NH_MALFORMED;
    }
    if (pilot.stopped) {
      return NH_CLOSED;
    }
    if (pilot.invalidation_depth != 0) {
      return NH_BUSY;
    }
    const int status = ensure_session();
    if (status != NH_OK) {
      return status;
    }
    const NhCallbackResult r = nh_callback_register(pilot.session, callback, userdata);
    if (r.status == NH_OK) {
      *out = r.handle;
      marker("service_register", NH_OK, r.handle.slot);
    }
    return r.status;
  }
  catch (...) {
    return NH_FAILED;
  }
}
extern "C" NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_service_unregister(
    NhCallbackHandle handle) noexcept
{
  using namespace blender;
  try {
    if (!BLI_thread_is_main()) {
      return NH_FAILED;
    }
    // After teardown the session (and every registration) no longer exists.
    if (!pilot.active) {
      return NH_CLOSED;
    }
    return nh_callback_unregister(pilot.session, handle);
  }
  catch (...) {
    return NH_FAILED;
  }
}
// #216 native input registration and teardown exports (OURS). Registers one native
// input callback on the default host-core session; WM_narwhal_host_core_input
// delivers normalized key/modifier/UTF-8/pointer events under the session fence.
// Main thread only, refused during shutdown and guarded replacement.
extern "C" NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_input_register(
    NhInputCallback callback, uintptr_t userdata, NhCallbackHandle *out) noexcept
{
  using namespace blender;
  try {
    if (!out) {
      return NH_MALFORMED;
    }
    *out = {};
    if (!BLI_thread_is_main()) {
      return NH_FAILED;
    }
    if (!callback) {
      return NH_MALFORMED;
    }
    if (pilot.stopped) {
      return NH_CLOSED;
    }
    if (pilot.invalidation_depth != 0) {
      return NH_BUSY;
    }
    const int status = ensure_session();
    if (status != NH_OK) {
      return status;
    }
    const NhCallbackResult r = nh_input_register(pilot.session, callback, userdata);
    if (r.status == NH_OK) {
      *out = r.handle;
      marker("input_register", NH_OK, r.handle.slot);
    }
    return r.status;
  }
  catch (...) {
    return NH_FAILED;
  }
}
extern "C" NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_input_unregister(
    NhCallbackHandle handle) noexcept
{
  using namespace blender;
  try {
    if (!BLI_thread_is_main()) {
      return NH_FAILED;
    }
    if (!pilot.active) {
      return NH_CLOSED;
    }
    return nh_input_unregister(pilot.session, handle);
  }
  catch (...) {
    return NH_FAILED;
  }
}
extern "C" NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_input_capture(
    NhCallbackHandle handle) noexcept
{
  using namespace blender;
  try {
    if (!BLI_thread_is_main()) {
      return NH_FAILED;
    }
    if (pilot.stopped) {
      return NH_CLOSED;
    }
    if (pilot.invalidation_depth != 0) {
      return NH_BUSY;
    }
    if (!pilot.active || pilot.window.slot == 0) {
      return NH_STALE;
    }
    return nh_input_capture(pilot.session, pilot.window, handle);
  }
  catch (...) {
    return NH_FAILED;
  }
}
extern "C" NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_input_release(
    NhCallbackHandle handle) noexcept
{
  using namespace blender;
  try {
    if (!BLI_thread_is_main()) {
      return NH_FAILED;
    }
    if (!pilot.active) {
      return NH_CLOSED;
    }
    if (pilot.window.slot == 0) {
      return NH_STALE;
    }
    return nh_input_release(pilot.session, pilot.window, handle);
  }
  catch (...) {
    return NH_FAILED;
  }
}
// H3 clipboard exports (OURS). UTF-8 text of the host clipboard (selection 0) or the
// primary selection (1, where the platform has one). Main thread only; never in the
// middle of a guarded replacement. `length` always reports the full text size, so a
// CAPACITY refusal tells the caller how much to allocate. Bounded by NH_CLIPBOARD_LIMIT.
extern "C" NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_clipboard_get(
    uint32_t selection, uint8_t *buffer, uint32_t capacity, uint32_t *length) noexcept
{
  using namespace blender;
  try {
    if (!length) {
      return NH_MALFORMED;
    }
    *length = 0;
    if (selection > NH_CLIPBOARD_PRIMARY || (capacity != 0 && !buffer)) {
      return NH_MALFORMED;
    }
    if (!BLI_thread_is_main()) {
      return NH_BUSY;
    }
    if (pilot.stopped) {
      return NH_CLOSED;
    }
    if (pilot.invalidation_depth != 0) {
      return NH_BUSY;
    }
    return WM_narwhal_hooks_clipboard_get(selection == NH_CLIPBOARD_PRIMARY, buffer, capacity,
                                          length);
  }
  catch (...) {
    return NH_FAILED;
  }
}
extern "C" NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_clipboard_set(
    uint32_t selection, const uint8_t *utf8, uint32_t length) noexcept
{
  using namespace blender;
  try {
    if (selection > NH_CLIPBOARD_PRIMARY || (length != 0 && !utf8) ||
        length > NH_CLIPBOARD_LIMIT)
    {
      return NH_MALFORMED;
    }
    if (!BLI_thread_is_main()) {
      return NH_BUSY;
    }
    if (pilot.stopped) {
      return NH_CLOSED;
    }
    if (pilot.invalidation_depth != 0) {
      return NH_BUSY;
    }
    static const uint8_t empty = 0;
    return WM_narwhal_hooks_clipboard_set(selection == NH_CLIPBOARD_PRIMARY,
                                          length ? utf8 : &empty, length);
  }
  catch (...) {
    return NH_FAILED;
  }
}
// H4 timer exports (OURS): repeating callbacks on the default session, pumped from
// WM_narwhal_host_core_tick with a monotonic clock. Main thread only.
extern "C" NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_timer_schedule(
    uint32_t interval_ms, NhTimerCallback callback, uintptr_t userdata, NhTimerHandle *out) noexcept
{
  using namespace blender;
  try {
    if (!out) {
      return NH_MALFORMED;
    }
    *out = {};
    if (!BLI_thread_is_main()) {
      return NH_FAILED;
    }
    if (!callback) {
      return NH_MALFORMED;
    }
    if (pilot.stopped) {
      return NH_CLOSED;
    }
    const int status = ensure_session();
    if (status != NH_OK) {
      return status;
    }
    const NhTimerResult r = nh_timer_schedule(pilot.session, interval_ms, callback, userdata,
                                              now_ms());
    if (r.status == NH_OK) {
      *out = r.handle;
    }
    return r.status;
  }
  catch (...) {
    return NH_FAILED;
  }
}
extern "C" NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_timer_cancel(
    NhTimerHandle timer) noexcept
{
  using namespace blender;
  try {
    if (!BLI_thread_is_main()) {
      return NH_FAILED;
    }
    if (!pilot.active) {
      return NH_CLOSED;
    }
    return nh_timer_cancel(pilot.session, timer);
  }
  catch (...) {
    return NH_FAILED;
  }
}
// R2 redraw export (OURS): coalesced repaint of the attached window on the next tick.
extern "C" NARWHAL_HOST_CORE_EXPORT int32_t narwhal_host_core_redraw_request() noexcept
{
  using namespace blender;
  if (!BLI_thread_is_main()) {
    return NH_FAILED;
  }
  if (pilot.stopped || !pilot.active) {
    return NH_CLOSED;
  }
  pilot.native_redraw = true;
  return NH_OK;
}
// R4 (wm_narwhal_hooks.cc): installs the paint-time region source in the native painter.
extern "C" int32_t WM_narwhal_hooks_region_painter_set(NhRegionPaintCallback callback,
                                                       uintptr_t userdata) noexcept;
namespace blender {
namespace {
// R2 (OURS): the services table handed to attached in-process libraries. Process
// lifetime; every entry is one of the exports above with its own guards.
const NhHostApi narwhal_host_api = {
    NH_HOST_API_VERSION,
    sizeof(NhHostApi),
    narwhal_host_core_input_register,
    narwhal_host_core_input_unregister,
    narwhal_host_core_input_capture,
    narwhal_host_core_input_release,
    narwhal_host_core_clipboard_get,
    narwhal_host_core_clipboard_set,
    narwhal_host_core_timer_schedule,
    narwhal_host_core_timer_cancel,
    narwhal_host_core_redraw_request,
    WM_narwhal_hooks_region_painter_set,
};
const NhHostApi *host_api() noexcept
{
  return &narwhal_host_api;
}
}  // namespace
}  // namespace blender
