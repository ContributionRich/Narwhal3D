/* SPDX-License-Identifier: GPL-2.0-or-later */
#pragma once
#ifdef NARWHAL_HOST_CORE_TESTING
#  include "narwhal_host_core_abi.h"
#endif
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
