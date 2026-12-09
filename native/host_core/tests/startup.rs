use narwhal_host_core::{startup::*, *};
use std::ffi::{c_char, CStr};

fn profile() -> (i32, StartupProfile) {
    let mut p = StartupProfile {
        version: VERSION,
        size: std::mem::size_of::<StartupProfile>() as u32,
        steps: 0,
        unit_system: 0,
        length_unit: std::ptr::null(),
        marker_name: std::ptr::null(),
    };
    let status = unsafe { nh_startup_profile(&mut p) };
    (status, p)
}

fn complete() -> StartupReport {
    StartupReport {
        version: VERSION,
        size: std::mem::size_of::<StartupReport>() as u32,
        applied: STEPS_ALL,
        objects_remaining: 0,
        scenes: 1,
        scenes_in_profile_units: 1,
        reserved: 0,
    }
}

fn commit(report: &StartupReport, pid: u64, capacity: usize) -> (i32, String) {
    let mut buffer = vec![b'x' as c_char; capacity.max(1)];
    let status = unsafe { nh_startup_commit(report, pid, buffer.as_mut_ptr(), capacity) };
    let text = unsafe { CStr::from_ptr(buffer.as_ptr()) };
    (status, text.to_string_lossy().into_owned())
}

#[test]
fn profile_names_every_step_and_the_millimetre_metric_units() {
    let (status, p) = profile();
    assert_eq!(status, OK);
    assert_eq!(p.steps, 15);
    assert_eq!(
        p.steps,
        STEP_SESSION_ONLY_PREFERENCES | STEP_NO_SPLASH | STEP_EMPTY_SCENE | STEP_SCENE_UNITS
    );
    assert_eq!(p.unit_system, UNIT_SYSTEM_METRIC);
    assert_eq!(unsafe { CStr::from_ptr(p.length_unit) }, c"MILLIMETERS");
    assert_eq!(
        unsafe { CStr::from_ptr(p.marker_name) },
        c"NARWHAL3D_NATIVE_STARTUP"
    );
}

#[test]
fn profile_rejects_malformed_requests() {
    assert_eq!(
        unsafe { nh_startup_profile(std::ptr::null_mut()) },
        MALFORMED
    );
    let mut p = profile().1;
    p.version = 2;
    assert_eq!(unsafe { nh_startup_profile(&mut p) }, VERSION_MISMATCH);
    p.version = VERSION;
    p.size -= 8;
    assert_eq!(unsafe { nh_startup_profile(&mut p) }, MALFORMED);
}

#[test]
fn complete_report_admits_this_process_only() {
    assert_eq!(
        commit(&complete(), 31337, MARKER_CAPACITY),
        (OK, "1:31337".into())
    );
    assert_eq!(
        commit(&complete(), u64::MAX, MARKER_CAPACITY),
        (OK, format!("1:{}", u64::MAX))
    );
    // pid zero is never a process.
    assert_eq!(
        commit(&complete(), 0, MARKER_CAPACITY),
        (MALFORMED, String::new())
    );
}

#[test]
fn every_missing_step_or_unfinished_scene_is_refused() {
    for step in [
        STEP_SESSION_ONLY_PREFERENCES,
        STEP_NO_SPLASH,
        STEP_EMPTY_SCENE,
        STEP_SCENE_UNITS,
    ] {
        let mut r = complete();
        r.applied &= !step;
        assert_eq!(commit(&r, 7, MARKER_CAPACITY), (INCOMPLETE, String::new()));
    }
    let mut r = complete();
    r.applied |= 16;
    assert_eq!(commit(&r, 7, MARKER_CAPACITY).0, INCOMPLETE);
    let mut r = complete();
    r.objects_remaining = 1;
    assert_eq!(commit(&r, 7, MARKER_CAPACITY).0, INCOMPLETE);
    let mut r = complete();
    r.scenes = 0;
    r.scenes_in_profile_units = 0;
    assert_eq!(commit(&r, 7, MARKER_CAPACITY).0, INCOMPLETE);
    let mut r = complete();
    r.scenes = 2;
    assert_eq!(commit(&r, 7, MARKER_CAPACITY).0, INCOMPLETE);
}

#[test]
fn malformed_reports_and_buffers_are_refused_without_a_marker() {
    let mut r = complete();
    r.version = 0;
    assert_eq!(
        commit(&r, 7, MARKER_CAPACITY),
        (VERSION_MISMATCH, String::new())
    );
    let mut r = complete();
    r.size += 1;
    assert_eq!(commit(&r, 7, MARKER_CAPACITY), (MALFORMED, String::new()));
    let mut r = complete();
    r.reserved = 1;
    assert_eq!(commit(&r, 7, MARKER_CAPACITY), (MALFORMED, String::new()));
    let mut buffer = [b'x' as c_char; 8];
    assert_eq!(
        unsafe { nh_startup_commit(std::ptr::null(), 7, buffer.as_mut_ptr(), 8) },
        MALFORMED
    );
    assert_eq!(buffer[0], 0);
    assert_eq!(
        unsafe { nh_startup_commit(&complete(), 7, std::ptr::null_mut(), 8) },
        MALFORMED
    );
    // "1:12345678" needs 11 bytes with its terminator.
    assert_eq!(commit(&complete(), 12345678, 10), (CAPACITY, String::new()));
    assert_eq!(commit(&complete(), 12345678, 11), (OK, "1:12345678".into()));
}
