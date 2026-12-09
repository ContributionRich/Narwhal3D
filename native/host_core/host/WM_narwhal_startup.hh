/* SPDX-License-Identifier: GPL-2.0-or-later */
#pragma once
namespace blender {
struct Main;
/* Apply the native startup profile (host_core `startup.rs`) to freshly read startup data:
 * session-only preferences, no splash, an empty scene and millimetre units. Called once,
 * after the startup file is read and before Python starts. On a complete report it sets
 * `NARWHAL3D_NATIVE_STARTUP=1:<pid>`; otherwise the marker stays unset and the bootstrap
 * refuses to register the application. */
void WM_narwhal_native_startup(Main *bmain) noexcept;
}  // namespace blender
