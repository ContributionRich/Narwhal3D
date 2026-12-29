//! `linux-host-bundle`: the release native-host bundle is built in the pinned image with
//! link-time origin RUNPATHs and is refused above the GLIBC 2.35 ceiling.
use narwhal_source_tools::linux_host_bundle::{self as h, Args};
use std::fs;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn args() -> Args {
    Args {
        source_root: "/src".into(),
        occt_source: "/occt".into(),
        opennurbs_source: "/on".into(),
        work: "/w".into(),
        jobs: 6,
    }
}

#[test]
fn occt_toolkits_cover_everything_geometry_core_links() {
    let build = fs::read_to_string(repo().join("native/geometry_core/build.rs")).unwrap();
    let start = build.find("const REQUIRED_LIBRARIES").unwrap();
    let block = &build[start..start + build[start..].find("];").unwrap()];
    let required: Vec<&str> = block.split('"').skip(1).step_by(2).collect();
    assert!(required.len() > 15, "parsed {required:?}");
    for name in required {
        assert!(
            h::OCCT_TOOLKITS.contains(&name),
            "{name} is linked but not built"
        );
    }
}

#[test]
fn occt_gets_the_checker_runpath_at_link_time_and_unversioned_sonames() {
    let c = h::occt_configure();
    // The checker's `lib/occt/*` RUNPATH row (narwhal_host_bundle/src/main.rs `rpath`).
    let checker =
        fs::read_to_string(repo().join("native/narwhal_host_bundle/src/main.rs")).unwrap();
    assert!(checker.contains(&format!(
        "\"lib/occt/\") {{\n        \"{}\"",
        h::OCCT_RUNPATH
    )));
    for flag in [
        format!("-DCMAKE_INSTALL_RPATH={}", h::OCCT_RUNPATH),
        "-DCMAKE_BUILD_WITH_INSTALL_RPATH=ON".into(),
        "-DCMAKE_INSTALL_RPATH_USE_LINK_PATH=OFF".into(),
        "-DCMAKE_PLATFORM_NO_VERSIONED_SONAME=ON".into(),
        "-DBUILD_LIBRARY_TYPE=Shared".into(),
        "-DCMAKE_SHARED_LINKER_FLAGS=-Wl,--enable-new-dtags,-z,relro,-z,now".into(),
    ] {
        assert!(c.contains(&flag), "missing {flag}");
    }
}

#[test]
fn every_step_runs_offline_in_the_pinned_image_and_never_rewrites() {
    let a = args();
    let p = h::container_prefix(
        &a,
        Path::new("/src"),
        Path::new("/w"),
        Path::new("/home/u"),
        "x",
    );
    assert!(p.contains(&"--network=none".to_string()));
    assert!(p.contains(&"--pull=never".to_string()));
    assert_eq!(p.last().unwrap(), h::IMAGE);
    assert!(h::IMAGE.contains("manylinux_2_28_x86_64@sha256:"));
    let mounts: Vec<&String> = p
        .windows(2)
        .filter(|w| w[0] == "-v")
        .map(|w| &w[1])
        .collect();
    assert_eq!(mounts.len(), 7);
    for m in &mounts {
        assert!(
            m.ends_with(":ro") || m == &"/w:/work:rw",
            "unexpected writable mount {m}"
        );
    }
    assert!(mounts.iter().any(|m| *m == "/src:/proj:ro"));
    let steps = h::steps(a.jobs);
    let names: Vec<&str> = steps.iter().map(|(n, _)| *n).collect();
    let at = |n: &str| names.iter().position(|x| *x == n).unwrap();
    assert!(at("occt-build") < at("build-owned") && at("checker") < at("build-owned"));
    assert!(at("build-owned") < at("bundle") && at("bundle") < at("check"));
    assert!(at("check") < at("witness"));
    for (name, step) in &steps {
        assert!(
            !step.iter().any(|s| s.contains("allow-third-party-rewrite")),
            "{name} uses the dev rewrite fallback"
        );
    }
    let build = &steps[at("occt-build")].1;
    for tk in h::OCCT_TOOLKITS {
        assert!(build.contains(&tk.to_string()));
    }
    assert!(
        build.contains(&"6".to_string()),
        "jobs reach the OCCT build"
    );
}

#[test]
fn bundle_above_the_glibc_ceiling_is_refused() {
    let dir = std::env::temp_dir().join(format!("nw-hostbundle-glibc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("lib/occt")).unwrap();
    // Each fake ELF's content is the readelf --version-info text the injected reader returns.
    let elf = |name: &str, needs: &str| {
        let mut bytes = b"\x7fELF".to_vec();
        bytes.extend_from_slice(needs.as_bytes());
        fs::write(dir.join(name), bytes).unwrap();
    };
    let info = |p: &Path| -> Result<String, String> {
        Ok(String::from_utf8_lossy(&fs::read(p).unwrap()[4..]).into_owned())
    };
    let need = |v: &str| format!("  0x0010:   Name: GLIBC_{v}  Flags: none  Version: 2\n");
    elf("lib/occt/libTKernel.so", &(need("2.17") + &need("2.28")));
    elf("lib/libother.so", &need("2.35"));
    // A string that only mentions a version is not a need (the checker's BOUNDARY text).
    fs::create_dir_all(dir.join("bin")).unwrap();
    elf(
        "bin/narwhal-host-bundle",
        &(String::from("may require GLIBC_2.44\n") + &need("2.28")),
    );
    // Non-ELF text is never inspected.
    fs::write(dir.join("ABI-VERSIONS.txt"), need("2.44")).unwrap();
    assert_eq!(h::glibc_floor_with(&dir, info).unwrap(), (2, 35));
    elf("lib/libnew.so", &need("2.36"));
    let err = h::glibc_floor_with(&dir, info).unwrap_err();
    fs::remove_dir_all(&dir).unwrap();
    assert!(
        err.contains("libnew.so") && err.contains("GLIBC_2.36"),
        "{err}"
    );
}

#[test]
fn real_readelf_needs_are_read() {
    // /usr/bin/true needs some GLIBC_2.N on every glibc system.
    let out = std::process::Command::new("readelf")
        .args(["--version-info", "/usr/bin/true"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        h::needed_glibc(&text).is_some_and(|v| v >= (2, 2)),
        "{text}"
    );
    assert_eq!(h::needed_glibc("GLIBC_2.44 in a message\n"), None);
}

#[test]
fn arguments_are_required_and_bounded() {
    let base: Vec<String> = [
        "--source-root",
        "/s",
        "--occt-source",
        "/o",
        "--opennurbs-source",
        "/n",
        "--work",
        "/w",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(h::parse_args(&base).unwrap().jobs, 4);
    let mut bad = base.clone();
    bad.extend(["--jobs".into(), "0".into()]);
    assert!(h::parse_args(&bad).is_err());
    assert!(h::parse_args(&base[..6]).is_err());
}
