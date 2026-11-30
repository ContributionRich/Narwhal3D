namespace blender {
#pragma once
struct wmWindowManager;
struct wmWindow;
struct bContext { void *main; wmWindowManager *wm; wmWindow *win; void *scene; };
inline auto CTX_data_main(const bContext *c) { return c->main; }
inline auto CTX_wm_manager(const bContext *c) { return c->wm; }
inline auto CTX_wm_window(const bContext *c) { return c->win; }
inline auto CTX_data_scene(const bContext *c) { return c->scene; }

}
