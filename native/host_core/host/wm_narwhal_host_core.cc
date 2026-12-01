/* SPDX-License-Identifier: GPL-2.0-or-later */
#include "WM_narwhal_host_core.hh"
#include "narwhal_host_core_abi.h"
#include "BKE_context.hh"
#include "BLI_threads.h"
#include "DNA_windowmanager_types.h"
#include <array>
#include <cstddef>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <type_traits>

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

namespace blender {
namespace {
// NARWHAL_HOST_CORE_PILOT_V1: native opt-in foundation, not a full host API.
constexpr const char *provenance = "NARWHAL_HOST_CORE_PILOT_V1";
struct Pilot {
  NhSessionHandle session{};
  NhObjectHandle object{};
  NhCallbackHandle callback{};
  NhTaskHandle pending{};
  uint64_t task_events = 0;
  std::array<uintptr_t, 6> identities{};
  uint64_t ticks = 0;
  unsigned markers = 0;
  unsigned invalidation_depth = 0;
  bool active = false;
  bool stopped = false;
};
Pilot pilot;
void marker(const char *phase, int status, uint64_t value) noexcept
{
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
void teardown() noexcept
{
  if (!pilot.active) {
    return;
  }
  // Destroy is the drain fence for both object and callback. On failure retain
  // state; callback code and userdata (zero) have process lifetime regardless.
  const int closed = nh_tasks_close(pilot.session);
  if (closed != NH_OK) {
    marker("queue_close_error", closed, pilot.ticks);
    return;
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
  }
}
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
    if (pilot.active && pilot.object.slot != 0) {
      const int status = nh_object_invalidate(pilot.session, pilot.object);
      if (status != NH_OK) {
        marker("invalidate_refused", status, pilot.ticks);
        return false; // No state changed; no caller may free host resources.
      }
      // Invalidation has committed. Record it before retryable receipt cleanup;
      // a BUSY cleanup must never leave the host retrying a stale object forever.
      pilot.object = {};
      pilot.identities = {};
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
#endif
void WM_narwhal_host_core_tick(bContext *C) noexcept
{
  try {
    // Check thread before accessing even process-local pilot state.
    if (!BLI_thread_is_main()) {
      return;
    }
    if (pilot.stopped || pilot.invalidation_depth != 0 || !C) {
      return;
    }
    const char *enabled = std::getenv("NARWHAL_HOST_CORE_PILOT");
    if (!enabled || std::strcmp(enabled, "1") != 0) {
      return;
    }
    if (!pilot.active) {
      const NhSessionResult s = nh_session_create({NH_ABI_VERSION, sizeof(NhConfig), 0});
      if (s.status != NH_OK) {
        marker("init", s.status, 0);
        return;
      }
      pilot.session = s.handle;
      pilot.active = true;
      const NhCallbackResult cb = nh_callback_register(pilot.session, receive, 0);
      if (cb.status != NH_OK) {
        marker("init", cb.status, 0);
        teardown();
        return;
      }
      pilot.callback = cb.handle;
      marker("init", NH_OK, 0);
    }
    wmWindowManager *wm = CTX_wm_manager(C);
    wmWindow *win = CTX_wm_window(C);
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
      if (pilot.object.slot != 0) {
        const int status = nh_object_invalidate(pilot.session, pilot.object);
        if (status != NH_OK) {
          marker("invalidate_error", status, pilot.ticks);
          return; // Never dispatch an old handle after an observed identity change.
        }
        pilot.object = {};
        pilot.identities = {};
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
    // OURS: kind 1 is a pilot tick; payload is a counter, not Blender event semantics.
    const NhEvent event{NH_ABI_VERSION, sizeof(NhEvent), pilot.object, 1, 0, ++pilot.ticks};
    const int status = nh_dispatch(pilot.session, event);
    if (status != NH_OK) {
      marker("dispatch_error", status, pilot.ticks);
      return;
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
  }
  catch (...) {
    marker("tick_exception", NH_FAILED, 0);
  }
}
void WM_narwhal_host_core_exit() noexcept
{
  try {
    if (!BLI_thread_is_main()) {
      return;
    }
    pilot.stopped = true;
    teardown();
  }
  catch (...) {
    marker("exit_exception", NH_FAILED, 0);
  }
}
}
