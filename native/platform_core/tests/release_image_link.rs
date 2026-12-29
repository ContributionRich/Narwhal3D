//! The pinned manylinux release image has no libwayland development files, and the
//! packaged library must not need libwayland-client to load on an X11-only desktop:
//! the portal chooser's Wayland support loads it at run time (`dlopen`), as winit does.
#[test]
fn wayland_client_is_loaded_at_run_time_not_linked() {
    let manifest = include_str!("../Cargo.toml");
    let line = manifest
        .lines()
        .find(|l| l.starts_with("wayland-backend "))
        .expect("platform_core pins wayland-backend");
    assert!(line.contains("\"dlopen\""), "{line}");
    // Cargo.lock agrees: wayland-sys is resolved with its dlopen-only dependency.
    let lock = include_str!("../Cargo.lock");
    let sys = &lock[lock.find("name = \"wayland-sys\"").unwrap()..];
    let sys = &sys[..sys.find("\n\n").unwrap()];
    assert!(sys.contains("\"once_cell\""), "{sys}");
}
