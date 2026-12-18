/* SPDX-License-Identifier: GPL-2.0-or-later */
/* NARWHAL_HOST_HOOKS_V1 (OURS): the Blender-specific halves of the native hooks.
 * H1: the area/region under an input event, normalized to NH_AREA_* / NH_REGION_* kinds.
 * H3: UTF-8 clipboard text through WM_clipboard_text_get/_set (GHOST does the platform work).
 * R2: load the in-process native libraries named by the environment and hand each the host
 *     services table, so they register their own receivers without any Python.
 * No Blender pointer or enum value leaves this file. */
#include "WM_narwhal_host_core.hh"
#include "narwhal_host_core_abi.h"

#include "BKE_screen.hh"
#include "BLI_listbase.h"
#include "DNA_screen_types.h"
#include "DNA_space_types.h"
#include "ED_screen.hh"
#include "MEM_guardedalloc.h"
#include "WM_api.hh"

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#ifdef _WIN32
#  include <windows.h>
#else
#  include <dlfcn.h>
#endif

namespace blender {

static uint32_t narwhal_area_kind(const int spacetype)
{
  switch (spacetype) {
    case SPACE_VIEW3D: return NH_AREA_VIEW3D;
    case SPACE_INFO: return NH_AREA_INFO;
    case SPACE_STATUSBAR: return NH_AREA_STATUSBAR;
    case SPACE_TOPBAR: return NH_AREA_TOPBAR;
    default: return NH_AREA_OTHER;
  }
}

static uint32_t narwhal_region_kind(const int regiontype)
{
  switch (regiontype) {
    case RGN_TYPE_WINDOW: return NH_REGION_MAIN;
    case RGN_TYPE_HEADER: return NH_REGION_HEADER;
    case RGN_TYPE_FOOTER: return NH_REGION_FOOTER;
    case RGN_TYPE_TOOLS: return NH_REGION_TOOLS;
    case RGN_TYPE_UI: return NH_REGION_SIDEBAR;
    case RGN_TYPE_TOOL_HEADER: return NH_REGION_TOOL_HEADER;
    default: return NH_REGION_OTHER;
  }
}

void WM_narwhal_hooks_region(const wmWindow *win, const int xy[2], NarwhalRegionHit &out) noexcept
{
  out = NarwhalRegionHit{};
  if (win == nullptr) {
    return;
  }
  const bScreen *screen = WM_window_get_active_screen(win);
  if (screen == nullptr) {
    return;
  }
  ScrArea *area = BKE_screen_find_area_xy(screen, SPACE_TYPE_ANY, xy);
  if (area == nullptr) {
    return;
  }
  const int index = BLI_findindex(&screen->areabase, area);
  if (index < 0) {
    return;
  }
  out.area = narwhal_area_kind(area->spacetype);
  out.area_index = uint32_t(index) + 1;
  /* Same lookup Blender's own handlers use: overlapping regions count only where drawn. */
  const ARegion *region = ED_area_find_region_xy_visual(area, RGN_TYPE_ANY, xy);
  if (region == nullptr || region->winx <= 0 || region->winy <= 0) {
    return;
  }
  const int x = xy[0] - region->winrct.xmin;
  const int y = xy[1] - region->winrct.ymin;
  if (x < 0 || y < 0 || x >= region->winx || y >= region->winy) {
    return;
  }
  out.region = narwhal_region_kind(region->regiontype);
  out.x = x;
  out.y = y;
  out.width = uint32_t(region->winx);
  out.height = uint32_t(region->winy);
}

int32_t WM_narwhal_hooks_clipboard_get(const bool primary,
                                       uint8_t *buffer,
                                       const uint32_t capacity,
                                       uint32_t *length) noexcept
{
  int len = 0;
  char *text = WM_clipboard_text_get(primary, true, &len);
  if (text == nullptr) {
    *length = 0;
    return NH_OK; /* Empty clipboard (or one holding no text). */
  }
  int32_t status = NH_OK;
  if (len < 0 || uint64_t(len) > NH_CLIPBOARD_LIMIT) {
    *length = 0;
    status = NH_CAPACITY;
  }
  else {
    *length = uint32_t(len);
    if (uint32_t(len) > capacity) {
      status = NH_CAPACITY; /* `length` reports the size needed; nothing is copied. */
    }
    else if (len > 0) {
      std::memcpy(buffer, text, size_t(len));
    }
  }
  MEM_delete(text);
  return status;
}

int32_t WM_narwhal_hooks_clipboard_set(const bool primary,
                                       const uint8_t *utf8,
                                       const uint32_t length) noexcept
{
  try {
    /* WM_clipboard_text_set takes a C string: an embedded NUL would silently truncate. */
    if (std::memchr(utf8, 0, length) != nullptr) {
      return NH_MALFORMED;
    }
    const std::string text(reinterpret_cast<const char *>(utf8), length);
    WM_clipboard_text_set(text.c_str(), primary);
    return NH_OK;
  }
  catch (...) {
    return NH_FAILED;
  }
}

/* One environment variable per attachable library; only exact absolute paths are loaded. */
static const char *const narwhal_attach_variables[] = {"NARWHAL_UI_CORE_LIBRARY"};
static const char *const narwhal_attach_symbol = "narwhal_ui_core_host_attach";

unsigned WM_narwhal_hooks_attach(const void *api) noexcept
{
  unsigned attached = 0;
  for (const char *variable : narwhal_attach_variables) {
    const char *path = std::getenv(variable);
    if (path == nullptr || path[0] == '\0') {
      continue;
    }
    int status = NH_FAILED;
#ifdef _WIN32
    const bool absolute = std::strlen(path) > 2 && path[1] == ':';
    HMODULE library = absolute ? LoadLibraryA(path) : nullptr;
    void *entry = library ? reinterpret_cast<void *>(GetProcAddress(library, narwhal_attach_symbol)) :
                            nullptr;
#else
    const bool absolute = path[0] == '/';
    /* RTLD_LOCAL: a later in-process loader of the same path receives this same handle. */
    void *library = absolute ? dlopen(path, RTLD_NOW | RTLD_LOCAL) : nullptr;
    void *entry = library ? dlsym(library, narwhal_attach_symbol) : nullptr;
#endif
    if (!absolute) {
      status = NH_MALFORMED;
    }
    else if (entry != nullptr) {
      status = reinterpret_cast<NhHostAttach>(entry)(static_cast<const NhHostApi *>(api));
      if (status == NH_OK) {
        ++attached;
      }
    }
    std::fprintf(stderr,
                 "NARWHAL_HOST_CORE_ATTACH {\"schema\":1,\"variable\":\"%s\",\"loaded\":%s,"
                 "\"status\":%d}\n",
                 variable,
                 library ? "true" : "false",
                 status);
    std::fflush(stderr);
  }
  return attached;
}

}  // namespace blender
