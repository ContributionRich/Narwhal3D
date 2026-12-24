// SPDX-License-Identifier: GPL-3.0-or-later
//! Real executable secondary-instance path: no window/event loop/GPU is entered.
use narwhal_platform_host::instance::{claim, Role};
use std::time::{Duration, Instant};
#[test]
fn b6_actual_second_executable_forwards_native_path_exits_zero_without_display() {
    let directory = std::env::temp_dir().join(format!("nw-host-file-pass-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let Role::Primary(receiver) = claim(&directory).unwrap() else {
        panic!("primary")
    };
    let relative = std::path::PathBuf::from("a space 曲面 é.3dm");
    let configured = std::path::Path::new(env!("CARGO_BIN_EXE_narwhal-host"));
    // Cross runners may map Cargo's build-machine absolute path differently.
    // The built binary is also beside the test executable's deps directory.
    let binary = if configured.is_file() {
        configured.to_path_buf()
    } else {
        std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(configured.file_name().unwrap())
    };
    let binary = binary.canonicalize().expect("native executable path");
    let mut child = std::process::Command::new(binary)
        .arg(&relative)
        .current_dir(&directory)
        .env("NARWHAL_HOST_INSTANCE_DIR", &directory)
        // A direct start would hand over to a welcome built beside the host.
        .env("NARWHAL3D_NO_WELCOME", "1")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .spawn()
        .unwrap();
    let start = Instant::now();
    let request = loop {
        if let Some(r) = receiver.receive().unwrap() {
            break r;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!("secondary exited before forwarding: {status}");
        }
        if start.elapsed() > Duration::from_secs(8) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("no file passed on");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(request.path, Some(directory.join(relative)));
    request.acknowledge().unwrap();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            break;
        }
        if start.elapsed() > Duration::from_secs(8) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("secondary did not exit");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(receiver.receive().unwrap().is_none());
    drop(receiver);
    std::fs::remove_dir_all(directory).unwrap();
}
