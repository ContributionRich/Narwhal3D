/* SPDX-License-Identifier: GPL-2.0-or-later */
#pragma once
#ifdef NARWHAL_HOST_CORE_TESTING
#  include "narwhal_host_core_abi.h"
#endif
#include <cstdint>
namespace blender {
struct bContext;
struct wmWindow;
struct wmEvent;
void WM_narwhal_host_core_tick(bContext *C) noexcept;
// Opt-in native input service. True only when a native receiver HANDLED the event;
// the caller then removes and frees it instead of running host handlers.
bool WM_narwhal_host_core_input(bContext *C, wmWindow *win, const wmEvent *event) noexcept;
// False refuses shutdown: callers must not free host resources until drained.
bool WM_narwhal_host_core_exit() noexcept;
// No host pointers enter either lifetime notification. False leaves the core
// object intact: callers must return before any destructive host operation.
bool WM_narwhal_host_core_invalidate_begin() noexcept;
void WM_narwhal_host_core_invalidate_end() noexcept;
// wm_narwhal_hooks.cc (OURS): the Blender-specific halves of the native hooks. Plain
// types only; the core shim owns the ABI. Statuses are NH_* values. Main thread only.
struct NarwhalRegionHit {
  uint32_t area = 0, area_index = 0, region = 0;
  int32_t x = 0, y = 0;
  uint32_t width = 0, height = 0;
};
// The area/region under window point `xy`, normalized to NH_AREA_*/NH_REGION_* kinds.
void WM_narwhal_hooks_region(const wmWindow *win, const int xy[2], NarwhalRegionHit &out) noexcept;
int32_t WM_narwhal_hooks_clipboard_get(bool primary, uint8_t *buffer, uint32_t capacity,
                                       uint32_t *length) noexcept;
int32_t WM_narwhal_hooks_clipboard_set(bool primary, const uint8_t *utf8, uint32_t length) noexcept;
// Loads the in-process native libraries named by the environment once and hands each the
// host services table (`api` is a `const NhHostApi *`). Returns how many attached.
unsigned WM_narwhal_hooks_attach(const void *api) noexcept;
class NarwhalHostCoreLifetimeGuard {
  bool acquired_;
 public:
  NarwhalHostCoreLifetimeGuard() noexcept
      : acquired_(WM_narwhal_host_core_invalidate_begin()) {}
  ~NarwhalHostCoreLifetimeGuard() noexcept
  {
    if (acquired_) {
      WM_narwhal_host_core_invalidate_end();
    }
  }
  NarwhalHostCoreLifetimeGuard(const NarwhalHostCoreLifetimeGuard &) = delete;
  NarwhalHostCoreLifetimeGuard &operator=(const NarwhalHostCoreLifetimeGuard &) = delete;
  explicit operator bool() const noexcept { return acquired_; }
};
#ifdef NARWHAL_HOST_CORE_TESTING
NhSessionHandle WM_narwhal_host_core_test_session() noexcept;
NhObjectHandle WM_narwhal_host_core_test_object() noexcept;
NhDocumentHandle WM_narwhal_host_core_test_document() noexcept;
NhWindowHandle WM_narwhal_host_core_test_window() noexcept;
#endif
}
