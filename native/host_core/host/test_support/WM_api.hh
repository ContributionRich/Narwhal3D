#pragma once
// Native notifier boundary only; actual Blender headers qualify the real build.
#define NC_WINDOW (2 << 24)
namespace blender {
struct wmWindowManager;
struct wmWindow;
void WM_event_add_notifier_ex(wmWindowManager *, const wmWindow *, unsigned int, void *);
}
