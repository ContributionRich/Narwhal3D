// SPDX-License-Identifier: GPL-3.0-or-later
//! The staged-library Point-session admission probe (`command_probe`).

use narwhal_source_tools::app_gate::COMMAND_SESSION_EXPECTED;
use narwhal_source_tools::command_probe::point_session;
use std::path::Path;

#[test]
fn a_missing_library_is_refused_by_name() {
    let err = point_session(Path::new("/nonexistent/libnarwhal_application_core.so")).unwrap_err();
    assert!(err.contains("cannot load"), "{err}");
}

/// Set `NARWHAL_APPLICATION_CORE` to a built application core to drive a real session
/// (app-gate's staging path does this for every staged library).
#[test]
fn a_built_library_admits_a_real_point_session() {
    let Ok(library) = std::env::var("NARWHAL_APPLICATION_CORE") else {
        eprintln!("NARWHAL_APPLICATION_CORE unset: the staging gate drives the real session");
        return;
    };
    assert_eq!(
        point_session(Path::new(&library)).unwrap(),
        COMMAND_SESSION_EXPECTED
    );
}
