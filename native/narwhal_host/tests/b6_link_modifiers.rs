// SPDX-License-Identifier: GPL-3.0-or-later
//! Execute the actual shared build helper's output path, without SDK/window/GPU.
#[test]
fn b6_multiple_glue_archives_emit_windows_modifier_only_once() {
    let directory = std::env::temp_dir().join(format!("nw-link-modifiers-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let source = directory.join("check.rs");
    let helper = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("cpp/opennurbs_link.rs");
    std::fs::write(
        &source,
        format!(
            r#"
        #![allow(dead_code)]
        include!({helper:?});
        fn main() {{
            for _ in 0..2 {{
                for (kind,lib) in opennurbs_libraries("x86_64-pc-windows-gnu").unwrap() {{
                    emit_opennurbs_library(kind,lib);
                }}
            }}
        }}
    "#
        ),
    )
    .unwrap();
    let binary = directory.join(if cfg!(windows) { "check.exe" } else { "check" });
    let compile = std::process::Command::new("rustc")
        .arg("--edition=2021")
        .arg(&source)
        .arg("-o")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let output = std::process::Command::new(binary).output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        text.lines()
            .filter(|l| *l == "cargo:rustc-link-lib=static:-bundle=stdc++")
            .count(),
        1,
        "{text}"
    );
    std::fs::remove_dir_all(directory).unwrap();
}
