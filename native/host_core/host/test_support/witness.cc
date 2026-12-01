#include "WM_narwhal_host_core.hh"
#include "BKE_context.hh"
#include "DNA_windowmanager_types.h"
#include <cstdlib>
#include <cstring>
#include <cassert>
using namespace blender;
bool test_main_thread = true;
static unsigned fake_frees = 0;
static unsigned poll_busy = 0, release_busy = 0;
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
int main(int argc, char **argv) {
  wmWindowManager wm{};
  wmWindow win{};
  bContext c{nullptr, &wm, &win, nullptr};
  if (argc == 2 && (std::strcmp(argv[1], "enabled") == 0 || std::strcmp(argv[1], "stress") == 0 || std::strcmp(argv[1], "lifetime") == 0 || std::strcmp(argv[1], "contention") == 0)) {
    setenv("NARWHAL_HOST_CORE_PILOT", "1", 1);
  } else {
    unsetenv("NARWHAL_HOST_CORE_PILOT");
  }
  test_main_thread = false;
  blender::WM_narwhal_host_core_tick(&c);
  blender::WM_narwhal_host_core_exit();
  test_main_thread = true;
  if (argc == 2 && std::strcmp(argv[1], "contention") == 0) {
    contention_case(c);
    return 0;
  }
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
