// SPDX-License-Identifier: GPL-3.0-or-later
//! `linux-host-bundle`: build the release native-host bundle (patched OCCT, the PIC
//! openNURBS, the geometry core and the release host) inside the pinned manylinux_2_28
//! image, then bundle and check it with `narwhal-host-bundle` — without the third-party
//! rewrite fallback.
//!
//! Why a container: a host build links against the build machine's glibc/libstdc++
//! (MEASURED on a current distribution: GLIBC_2.44, GLIBCXX_3.4.36), far above the
//! GLIBC 2.35 release ceiling. Every OCCT toolkit gets its RUNPATH (`$ORIGIN:$ORIGIN/..`)
//! at link time, so `bundle` never rewrites an ELF. Each step is one `podman run` with
//! `--network=none`, the source mounted read-only and only the private work directory
//! writable. The finished bundle is refused if any ELF needs a newer glibc than 2.35.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type R<T> = Result<T, String>;

pub const IMAGE: &str = crate::linux_native_build::IMAGE;
/// The release glibc ceiling (the same one the AppImage assembler enforces).
pub const MAX_GLIBC: (u32, u32) = crate::runtime_libs::MAX_GLIBC;
/// The toolkits geometry_core links (scripts/build_patched_occt.sh builds the same set).
pub const OCCT_TOOLKITS: [&str; 22] = [
    "TKernel",
    "TKMath",
    "TKG2d",
    "TKG3d",
    "TKGeomBase",
    "TKBRep",
    "TKGeomAlgo",
    "TKTopAlgo",
    "TKPrim",
    "TKBO",
    "TKBool",
    "TKShHealing",
    "TKFillet",
    "TKOffset",
    "TKMesh",
    "TKHLR",
    "TKBinL",
    "TKBin",
    "TKDE",
    "TKXSBase",
    "TKDESTEP",
    "TKDEIGES",
];
/// Link-time RUNPATH of every OCCT toolkit in the bundle's `lib/occt/` (the checker's
/// `lib/occt/*` row): its siblings, then the geometry core one level up.
pub const OCCT_RUNPATH: &str = "$ORIGIN:$ORIGIN/..";
/// The pinned toolchain inside the image (gcc-toolset-14 comes with the image).
const PATH: &str = "/rustup/toolchains/1.95.0-x86_64-unknown-linux-gnu/bin:/opt/rh/gcc-toolset-14/root/usr/bin:/usr/local/bin:/usr/bin:/bin";
const CHECKER: &str = "/work/bundler-target/release/narwhal-host-bundle";
const OCCT_LIBS: &str = "/work/occt-build/lin64/gcc/lib";
const HOST_BUNDLE: &str = "/work/host-bundle";

#[derive(Debug, Clone)]
pub struct Args {
    pub source_root: PathBuf,
    pub occt_source: PathBuf,
    pub opennurbs_source: PathBuf,
    pub work: PathBuf,
    pub jobs: u32,
}

const USAGE: &str = "linux-host-bundle --source-root DIR --occt-source PATCHED_OCCT_SRC \
--opennurbs-source RHINO3DM_8_35_TREE --work NEW_PRIVATE_DIR [--jobs 1..16]";

pub fn parse_args(args: &[String]) -> R<Args> {
    let (mut root, mut occt, mut on, mut work, mut jobs) = (None, None, None, None, 4);
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1).ok_or(USAGE)?;
        match args[i].as_str() {
            "--source-root" => root = Some(PathBuf::from(value)),
            "--occt-source" => occt = Some(PathBuf::from(value)),
            "--opennurbs-source" => on = Some(PathBuf::from(value)),
            "--work" => work = Some(PathBuf::from(value)),
            "--jobs" => jobs = value.parse().map_err(|_| format!("bad --jobs {value}"))?,
            other => return Err(format!("unknown argument {other}; usage: {USAGE}")),
        }
        i += 2;
    }
    if !(1..=16).contains(&jobs) {
        return Err("--jobs must be 1..16".into());
    }
    Ok(Args {
        source_root: root.ok_or(USAGE)?,
        occt_source: occt.ok_or(USAGE)?,
        opennurbs_source: on.ok_or(USAGE)?,
        work: work.ok_or(USAGE)?,
        jobs,
    })
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// OCCT configure flags: shared, unversioned sonames (one name for linker and loader),
/// origin RUNPATH baked in at link time, RELRO/NOW, no display/image/font modules.
pub fn occt_configure() -> Vec<String> {
    let mut c = strings(&["cmake", "-S", "/occt-source", "-B", "/work/occt-build"]);
    c.extend(strings(&[
        "-DCMAKE_BUILD_TYPE=Release",
        "-DBUILD_LIBRARY_TYPE=Shared",
        "-DCMAKE_PLATFORM_NO_VERSIONED_SONAME=ON",
        "-DCMAKE_BUILD_WITH_INSTALL_RPATH=ON",
        "-DCMAKE_INSTALL_RPATH_USE_LINK_PATH=OFF",
        "-DCMAKE_SHARED_LINKER_FLAGS=-Wl,--enable-new-dtags,-z,relro,-z,now",
        "-DBUILD_MODULE_Visualization=OFF",
        "-DBUILD_MODULE_Draw=OFF",
        "-DBUILD_DOC_Overview=OFF",
        "-DUSE_FREETYPE=OFF",
        "-DUSE_FREEIMAGE=OFF",
        "-DUSE_OPENGL=OFF",
        "-DUSE_XLIB=OFF",
        "-DUSE_TK=OFF",
        "-DUSE_TCL=OFF",
        "-DUSE_TBB=OFF",
        "-DUSE_VTK=OFF",
    ]));
    c.push(format!("-DCMAKE_INSTALL_RPATH={OCCT_RUNPATH}"));
    c
}

/// Every step, in order: (name, command run inside the image).
pub fn steps(jobs: u32) -> Vec<(&'static str, Vec<String>)> {
    let j = jobs.to_string();
    let mut occt_build = strings(&[
        "cmake",
        "--build",
        "/work/occt-build",
        "--parallel",
        &j,
        "--target",
    ]);
    occt_build.extend(strings(&OCCT_TOOLKITS));
    vec![
        ("occt-configure", occt_configure()),
        ("occt-build", occt_build),
        ("opennurbs-configure", strings(&[
            "cmake", "-S", "/opennurbs-source/src/lib/opennurbs", "-B", "/work/on-pic",
            "-DCMAKE_BUILD_TYPE=Release", "-DCMAKE_POSITION_INDEPENDENT_CODE=ON",
            "-DCMAKE_CXX_FLAGS_RELEASE=-O2", "-DCMAKE_C_FLAGS_RELEASE=-O2",
            "-DCMAKE_POLICY_VERSION_MINIMUM=3.5",
        ])),
        ("opennurbs-build", strings(&[
            "cmake", "--build", "/work/on-pic", "--target", "opennurbsStatic", "--parallel", &j,
        ])),
        // The checker itself is an owned ELF: origin RUNPATH at link time (its README).
        ("checker", strings(&[
            "cargo", "rustc", "--offline", "--locked", "--release",
            "--manifest-path", "/proj/native/narwhal_host_bundle/Cargo.toml",
            "--bin", "narwhal-host-bundle", "--target-dir", "/work/bundler-target", "--",
            "-C", "strip=debuginfo", "-C",
            "link-arg=-Wl,--enable-new-dtags,-rpath,$ORIGIN/../lib:$ORIGIN/../lib/occt,-z,relro,-z,now",
        ])),
        ("build-owned", strings(&[
            CHECKER, "build-owned", "/proj", "/work/owned", "/occt-source", OCCT_LIBS,
            "/opennurbs-source", "/work/on-pic",
        ])),
        ("bundle", strings(&[
            CHECKER, "bundle", "/work/owned/target/release/narwhal-host",
            "/work/owned/target/release/libnarwhal_geometry_core.so", OCCT_LIBS, HOST_BUNDLE,
        ])),
        ("check", strings(&[CHECKER, "check", HOST_BUNDLE])),
        ("witness", strings(&[CHECKER, "witness", HOST_BUNDLE])),
        ("report-size", strings(&[CHECKER, "report-size", HOST_BUNDLE])),
    ]
}

/// The `podman run` prefix shared by every step.
pub fn container_prefix(
    a: &Args,
    root: &Path,
    work: &Path,
    home: &Path,
    step: &str,
) -> Vec<String> {
    let mut c = strings(&[
        "podman",
        "run",
        "--rm",
        "--pull=never",
        "--network=none",
        "--timeout=5400",
        "--security-opt",
        "label=disable",
        "--security-opt",
        "no-new-privileges",
        "--pids-limit=2048",
        "--memory=12g",
        "--memory-swap=12g",
        "--tmpfs",
        "/tmp:rw,size=2g",
        "--tmpfs",
        "/cargohome:rw,size=64m",
    ]);
    c.push(format!(
        "--name=narwhal-host-bundle-{step}-{}",
        std::process::id()
    ));
    c.push(format!("--cpus={}", a.jobs));
    for (source, destination, access) in [
        (root.to_path_buf(), "/proj", "ro"),
        (a.occt_source.clone(), "/occt-source", "ro"),
        (a.opennurbs_source.clone(), "/opennurbs-source", "ro"),
        (work.to_path_buf(), "/work", "rw"),
        (home.join(".rustup"), "/rustup", "ro"),
        (home.join(".cargo/registry"), "/cargohome/registry", "ro"),
        (home.join(".cargo/git"), "/cargohome/git", "ro"),
    ] {
        c.push("-v".into());
        c.push(format!("{}:{destination}:{access}", source.display()));
    }
    for value in [
        &format!("PATH={PATH}")[..],
        "CARGO_HOME=/cargohome",
        "RUSTUP_HOME=/rustup",
        "CARGO_NET_OFFLINE=true",
        "CARGO_INCREMENTAL=0",
        "HOME=/tmp",
        "LC_ALL=C",
        "TZ=UTC",
        // build-owned records `git status` of the read-only /proj, owned by another uid.
        "GIT_CONFIG_COUNT=1",
        "GIT_CONFIG_KEY_0=safe.directory",
        "GIT_CONFIG_VALUE_0=/proj",
    ] {
        c.push("-e".into());
        c.push(value.into());
    }
    c.extend(strings(&["-w", "/work", IMAGE]));
    c
}

fn absolute(path: &Path) -> R<PathBuf> {
    fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The highest `GLIBC_2.N` an ELF *needs*, from `readelf --version-info` text: only the
/// version-needs entries (`Name: GLIBC_2.N`) count. A string constant that merely
/// mentions a version (MEASURED: the checker's BOUNDARY.txt text says "GLIBC_2.44") is
/// not a requirement.
pub fn needed_glibc(version_info: &str) -> Option<(u32, u32)> {
    version_info
        .lines()
        .filter_map(|l| l.split("Name: GLIBC_2.").nth(1))
        .filter_map(|rest| {
            let minor: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            minor.parse().ok().map(|m| (2, m))
        })
        .max()
}

fn version_info(path: &Path) -> R<String> {
    let out = Command::new("readelf")
        .arg("--version-info")
        .arg(path)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("readelf: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "readelf --version-info failed on {}",
            path.display()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Every ELF's highest needed GLIBC_2.N; Err names the first above the ceiling.
pub fn glibc_floor(bundle: &Path) -> R<(u32, u32)> {
    glibc_floor_with(bundle, version_info)
}

pub fn glibc_floor_with(bundle: &Path, info: impl Fn(&Path) -> R<String>) -> R<(u32, u32)> {
    let mut best = (2, 0);
    let mut stack = vec![bundle.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let mut magic = [0u8; 4];
                let n = std::io::Read::read(
                    &mut fs::File::open(&path).map_err(|e| e.to_string())?,
                    &mut magic,
                )
                .map_err(|e| e.to_string())?;
                if n < 4 || &magic != b"\x7fELF" {
                    continue;
                }
                if let Some(v) = needed_glibc(&info(&path)?) {
                    if v > MAX_GLIBC {
                        return Err(format!(
                            "{} needs GLIBC_{}.{}, above the GLIBC_{}.{} release ceiling",
                            path.display(),
                            v.0,
                            v.1,
                            MAX_GLIBC.0,
                            MAX_GLIBC.1
                        ));
                    }
                    best = best.max(v);
                }
            }
        }
    }
    Ok(best)
}

pub fn run(a: &Args) -> R<PathBuf> {
    let root = absolute(&a.source_root)?;
    for (dir, what) in [
        (&a.occt_source, "patched OCCT source"),
        (&a.opennurbs_source, "openNURBS source"),
    ] {
        if !dir.join("CMakeLists.txt").is_file() && !dir.join("src/lib/opennurbs").is_dir() {
            return Err(format!("{what} not found: {}", dir.display()));
        }
    }
    if fs::symlink_metadata(&a.work).is_ok() {
        return Err(format!("work directory must be new: {}", a.work.display()));
    }
    fs::create_dir_all(&a.work).map_err(|e| e.to_string())?;
    let work = absolute(&a.work)?;
    if work.starts_with(&root) {
        return Err("work directory must be outside the source".into());
    }
    let a = Args {
        occt_source: absolute(&a.occt_source)?,
        opennurbs_source: absolute(&a.opennurbs_source)?,
        ..a.clone()
    };
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME unset")?);
    let mut record = String::new();
    for (name, step) in steps(a.jobs) {
        let mut command = container_prefix(&a, &root, &work, &home, name);
        command.extend(step);
        record.push_str(&format!("{name}\t{}\n", command.join(" ")));
        fs::write(work.join("BUILD-STEPS.txt"), &record).map_err(|e| e.to_string())?;
        let log = work.join(format!("{name}.log"));
        let stream = fs::File::create(&log).map_err(|e| e.to_string())?;
        eprintln!("linux-host-bundle: {name}");
        let status = Command::new(&command[0])
            .args(&command[1..])
            .stdin(Stdio::null())
            .stdout(stream.try_clone().map_err(|e| e.to_string())?)
            .stderr(stream)
            .status()
            .map_err(|e| format!("{}: {e}", command[0]))?;
        if !status.success() {
            return Err(format!(
                "{name} failed ({status}); inspect {}",
                log.display()
            ));
        }
    }
    let bundle = work.join("host-bundle");
    let floor = glibc_floor(&bundle)?;
    fs::write(
        work.join("GLIBC-FLOOR.txt"),
        format!("GLIBC_{}.{}\n", floor.0, floor.1),
    )
    .map_err(|e| e.to_string())?;
    println!(
        "linux-host-bundle: PASS {} (bundle/check/witness, no third-party rewrite; max GLIBC_{}.{})",
        bundle.display(), floor.0, floor.1
    );
    Ok(bundle)
}

pub fn cli(args: &[String]) -> R<()> {
    run(&parse_args(args)?).map(|_| ())
}
