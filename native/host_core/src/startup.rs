//! Native startup profile (#218, blocker A6): the first-session state the patched runtime
//! applies before any Python runs. C++ (`host/wm_narwhal_startup.cc`) owns Blender data and
//! reports what it changed; this module owns which steps exist, the values they set, and
//! whether a report is complete enough to admit the application.
//!
//! Admission is a process-scoped environment marker, `<marker_name>=1:<pid>`. The bootstrap
//! compares the pid with its own, so a marker inherited by a child process (or by a runtime
//! that lacks the hook) is never mistaken for this process's admission.
use super::*;
use std::ffi::c_char;
use std::io::Write;

/// Preferences are session-only: never written back on exit.
pub const STEP_SESSION_ONLY_PREFERENCES: u32 = 1;
/// No splash screen on startup.
pub const STEP_NO_SPLASH: u32 = 2;
/// The factory scene's objects are removed; the session opens on an empty model.
pub const STEP_EMPTY_SCENE: u32 = 4;
/// Every scene uses the profile's unit system and length unit.
pub const STEP_SCENE_UNITS: u32 = 8;
pub const STEPS_ALL: u32 =
    STEP_SESSION_ONLY_PREFERENCES | STEP_NO_SPLASH | STEP_EMPTY_SCENE | STEP_SCENE_UNITS;
/// MEASURED: `USER_UNIT_METRIC = 1` in Blender 5.2.2 `DNA_scene_types.h`.
pub const UNIT_SYSTEM_METRIC: u32 = 1;
/// A report naming a step the profile does not contain, or missing one, is refused.
pub const INCOMPLETE: i32 = 8;
/// Bytes the host must provide for the admission marker, terminator included.
pub const MARKER_CAPACITY: usize = 32;
const MARKER_NAME: &std::ffi::CStr = c"NARWHAL3D_NATIVE_STARTUP";
/// MEASURED: the identifier of the metric millimetre in `BKE_unit` (`rna_scene.cc` enum).
const LENGTH_UNIT: &std::ffi::CStr = c"MILLIMETERS";

#[repr(C)]
#[derive(Clone, Copy)]
pub struct StartupProfile {
    pub version: u32,
    pub size: u32,
    pub steps: u32,
    pub unit_system: u32,
    pub length_unit: *const c_char,
    pub marker_name: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct StartupReport {
    pub version: u32,
    pub size: u32,
    /// Steps the host completed.
    pub applied: u32,
    pub objects_remaining: u32,
    pub scenes: u32,
    pub scenes_in_profile_units: u32,
    pub reserved: u64,
}

/// Fill the startup profile. The caller sets `version` and `size`.
///
/// # Safety
/// `out` is null or points to a writable `StartupProfile`.
#[no_mangle]
pub unsafe extern "C" fn nh_startup_profile(out: *mut StartupProfile) -> i32 {
    let Some(out) = (unsafe { out.as_mut() }) else {
        return MALFORMED;
    };
    if out.version != VERSION {
        return VERSION_MISMATCH;
    }
    if out.size != std::mem::size_of::<StartupProfile>() as u32 {
        return MALFORMED;
    }
    *out = StartupProfile {
        version: VERSION,
        size: out.size,
        steps: STEPS_ALL,
        unit_system: UNIT_SYSTEM_METRIC,
        length_unit: LENGTH_UNIT.as_ptr(),
        marker_name: MARKER_NAME.as_ptr(),
    };
    OK
}

fn admit(report: &StartupReport) -> i32 {
    if report.version != VERSION {
        return VERSION_MISMATCH;
    }
    if report.size != std::mem::size_of::<StartupReport>() as u32 || report.reserved != 0 {
        return MALFORMED;
    }
    if report.applied != STEPS_ALL
        || report.objects_remaining != 0
        || report.scenes == 0
        || report.scenes_in_profile_units != report.scenes
    {
        return INCOMPLETE;
    }
    OK
}

/// Admit a completed startup report and write the marker value `1:<pid>` (NUL-terminated).
/// On any refusal the marker buffer, when present, is left empty.
///
/// # Safety
/// `report` is null or readable; `marker` is null or writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn nh_startup_commit(
    report: *const StartupReport,
    pid: u64,
    marker: *mut c_char,
    capacity: usize,
) -> i32 {
    if marker.is_null() || capacity == 0 {
        return MALFORMED;
    }
    let buffer = unsafe { std::slice::from_raw_parts_mut(marker.cast::<u8>(), capacity) };
    buffer[0] = 0;
    let Some(report) = (unsafe { report.as_ref() }) else {
        return MALFORMED;
    };
    if pid == 0 {
        return MALFORMED;
    }
    let status = admit(report);
    if status != OK {
        return status;
    }
    let mut value = Vec::with_capacity(MARKER_CAPACITY);
    let _ = write!(value, "1:{pid}");
    if value.len() >= capacity {
        return CAPACITY;
    }
    buffer[..value.len()].copy_from_slice(&value);
    buffer[value.len()] = 0;
    OK
}
