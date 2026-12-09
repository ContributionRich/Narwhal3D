/* SPDX-License-Identifier: GPL-2.0-or-later */
/* NARWHAL_NATIVE_STARTUP_V1 (#218, blocker A6): the application's first-session state,
 * applied natively before Python starts. The Rust host core owns the profile and admits
 * the report; this file only reads and writes Blender data. See docs/NATIVE_STARTUP.md. */
#include "WM_narwhal_startup.hh"
#include "narwhal_host_core_abi.h"

#include <cstdint>
#include <cstdio>
#include <cstring>
#ifdef _WIN32
#  include <process.h>
#else
#  include <unistd.h>
#endif

#include "BKE_lib_id.hh"
#include "BKE_main.hh"
#include "BKE_unit.hh"
#include "BLI_listbase.h"
#include "BLI_path_utils.hh"
#include "DNA_ID.h"
#include "DNA_scene_types.h"
#include "DNA_userdef_types.h"

namespace blender {

static int narwhal_length_unit_index(const int system, const char *identifier)
{
  const void *usys = nullptr;
  int len = 0;
  BKE_unit_system_get(system, B_UNIT_LENGTH, &usys, &len);
  for (int i = 0; usys != nullptr && i < len; i++) {
    const char *candidate = BKE_unit_identifier_get(usys, i);
    if (candidate != nullptr && std::strcmp(candidate, identifier) == 0) {
      return i;
    }
  }
  return -1;
}

void WM_narwhal_native_startup(Main *bmain) noexcept
{
  NhStartupProfile profile{};
  profile.version = NH_ABI_VERSION;
  profile.size = sizeof(profile);
  if (nh_startup_profile(&profile) != NH_OK || profile.marker_name == nullptr ||
      profile.length_unit == nullptr)
  {
    std::fprintf(stderr, "[narwhal3d] native startup: profile refused\n");
    return;
  }
  /* An inherited marker belongs to another process: never let it stand for this one. */
  BLI_setenv(profile.marker_name, nullptr);

  NhStartupReport report{};
  report.version = NH_ABI_VERSION;
  report.size = sizeof(report);
  if (profile.steps & NH_STARTUP_SESSION_ONLY_PREFERENCES) {
    U.pref_flag = eUserPref_PrefFlag(U.pref_flag & ~USER_PREF_FLAG_SAVE);
    report.applied |= NH_STARTUP_SESSION_ONLY_PREFERENCES;
  }
  if (profile.steps & NH_STARTUP_NO_SPLASH) {
    U.uiflag = eUserpref_UI_Flag(U.uiflag | USER_SPLASH_DISABLE);
    report.applied |= NH_STARTUP_NO_SPLASH;
  }
  if (bmain != nullptr && (profile.steps & NH_STARTUP_EMPTY_SCENE)) {
    /* Same result as removing every object with unlinking: users are cleared first. */
    BKE_main_id_tag_all(bmain, ID_TAG_DOIT, false);
    BKE_main_id_tag_idcode(bmain, ID_OB, ID_TAG_DOIT, true);
    BKE_id_multi_tagged_delete(bmain);
    report.applied |= NH_STARTUP_EMPTY_SCENE;
  }
  if (bmain != nullptr) {
    report.objects_remaining = uint32_t(BLI_listbase_count(&bmain->objects));
  }
  if (bmain != nullptr && (profile.steps & NH_STARTUP_SCENE_UNITS)) {
    const int system = int(profile.unit_system);
    const int length = narwhal_length_unit_index(system, profile.length_unit);
    for (Scene &scene : bmain->scenes) {
      report.scenes++;
      if (length < 0) {
        continue;
      }
      scene.unit.system = char(system);
      scene.unit.length_unit = char(length);
      scene.unit.mass_unit = char(BKE_unit_base_of_type_get(system, B_UNIT_MASS));
      report.scenes_in_profile_units++;
    }
    report.applied |= NH_STARTUP_SCENE_UNITS;
  }

#ifdef _WIN32
  const uint64_t pid = uint64_t(_getpid());
#else
  const uint64_t pid = uint64_t(getpid());
#endif
  char marker[NH_STARTUP_MARKER_CAPACITY];
  const int32_t status = nh_startup_commit(&report, pid, marker, sizeof(marker));
  if (status != NH_OK) {
    std::fprintf(stderr,
                 "[narwhal3d] native startup incomplete (status %d, steps 0x%x, "
                 "objects %u, scenes %u/%u)\n",
                 int(status),
                 unsigned(report.applied),
                 unsigned(report.objects_remaining),
                 unsigned(report.scenes_in_profile_units),
                 unsigned(report.scenes));
    return;
  }
  BLI_setenv(profile.marker_name, marker);
  std::printf("[narwhal3d] NARWHAL_NATIVE_STARTUP_V1 applied: %s=%s\n", profile.marker_name, marker);
  std::fflush(stdout);
}

}  // namespace blender
