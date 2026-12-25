//! Explicit Linux compact qualification; never stages or activates a runtime.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
/// The heavy-build lock in `$NARWHAL_LOCK_DIR` (unset or empty: `/tmp`).
fn heavy_lock() -> String {
    env::var_os("NARWHAL_LOCK_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
        .join("narwhal3d-heavy-build.lock")
        .display()
        .to_string()
}
fn run(root: &Path, log: &Path, seconds: u32, argv: &[String], red: bool) {
    let output = Command::new("timeout")
        .args(["--kill-after=5s", &format!("{seconds}s")])
        .args(argv)
        .current_dir(root)
        .output()
        .expect("start bounded qualification");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    fs::write(log, &text).expect("retain qualification log");
    if red {
        assert!(
            output.status.code() == Some(1)
                && text.contains("FAILED (failures=1)")
                && !text.contains("ERROR:"),
            "expected assertion RED: {}\n{text}",
            log.display()
        );
    } else {
        assert!(
            output.status.success(),
            "qualification failed: {}\n{text}",
            log.display()
        );
    }
    println!(
        "{} {}",
        log.display(),
        if red { "assertion RED" } else { "GREEN" }
    );
}
fn s(path: &Path) -> String {
    path.to_str().expect("UTF-8 qualification path").into()
}
fn main() {
    let args: Vec<_> = env::args_os().skip(1).map(PathBuf::from).collect();
    assert_eq!(
        args.len(),
        7,
        "qualify ROOT PYTHON OBSERVER_WORK PYTHON_INCLUDE CORE OUTPUT RUST_CHECK"
    );
    let (root, py, work, include, core, out) =
        (&args[0], &args[1], &args[2], &args[3], &args[4], &args[5]);
    if !cfg!(target_os = "linux") {
        panic!("compact Linux qualification only");
    }
    fs::create_dir_all(out).unwrap();
    let tree = work.join("rhino3dm-8.35.0");
    let pic = work.join("on-observe-pic");
    let native = root.join("native/document_observer");
    let bins = env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let archives: Vec<_> = [
        "libopennurbsStatic.a",
        "android_uuid/libandroid_uuid.a",
        "freetype263/libopennurbs_public_freetype.a",
        "zlib/libzlib.a",
    ]
    .map(|p| pic.join(p))
    .into();
    let compile = |source: &Path, output: &Path, shared: bool| {
        let mut cmd = vec![
            "flock".into(),
            "-w".into(),
            "120".into(),
            heavy_lock(),
            s(&root.join("scripts/source_tools.sh")),
            "memory-bound".into(),
            "--max".into(),
            "1024M".into(),
            "--".into(),
            "g++".into(),
            "-std=c++17".into(),
            "-O2".into(),
        ];
        if shared {
            compact_observer_check::qualify_cmd::build_native_variant(
                root, source, &tree, &archives,
            )
            .expect("build compact native ABI variant");
            cmd.extend([
                "-fPIC".into(),
                "-shared".into(),
                "-fvisibility=hidden".into(),
                "-Wl,--exclude-libs,ALL".into(),
                "-DNARWHAL_COMPACT_TEST".into(),
            ]);
        }
        for p in [
            include.clone(),
            tree.join("src/bindings"),
            tree.join("src/lib/pybind11/include"),
            tree.join("src/lib/opennurbs"),
            native.clone(),
        ] {
            cmd.push(format!("-I{}", p.display()));
        }
        if shared {
            cmd.extend([
                format!("-L{}", output.parent().unwrap().display()),
                "-lnarwhal_document_observer".into(),
                "-Wl,-rpath,$ORIGIN".into(),
            ]);
        }
        cmd.extend([s(source), "-Wl,--start-group".into()]);
        cmd.extend(archives.iter().map(|p| s(p)));
        cmd.extend([
            "-Wl,--end-group".into(),
            "-lpthread".into(),
            "-ldl".into(),
            "-lm".into(),
            "-o".into(),
            s(output),
        ]);
        cmd
    };
    let fixture = out.join("large.3dm");
    let generator = out.join("model-fixture");
    run(
        root,
        &out.join("fixture-build.log"),
        180,
        &compile(&native.join("tests/model_fixture.cpp"), &generator, false),
        false,
    );
    run(
        root,
        &out.join("fixture.log"),
        180,
        &[
            s(&root.join("scripts/source_tools.sh")),
            "memory-bound".into(),
            "--max".into(),
            "8192M".into(),
            "--".into(),
            s(&generator),
            s(&fixture),
        ],
        false,
    );
    let candidate = out.join("observer.cpp");
    fs::copy(native.join("observer.cpp"), &candidate).unwrap();
    let testlib = out.join("_narwhal_document_observer.so");
    run(
        root,
        &out.join("producer-build.log"),
        180,
        &compile(&candidate, &testlib, true),
        false,
    );
    run(
        root,
        &out.join("producer.log"),
        180,
        &[
            s(py),
            "-B".into(),
            s(&native.join("test_compact_host.py")),
            "--library".into(),
            s(&testlib),
            "--core".into(),
            s(core),
            "--checker".into(),
            s(&bins.join("compact-observer-check")),
        ],
        false,
    );
    let qualified = out.join("qualification");
    let checker = &args[6];
    run(
        root,
        &out.join("qualification.log"),
        300,
        &[
            s(&bins.join("observer-qualify")),
            "--root".into(),
            s(root),
            "--source-tree".into(),
            s(&tree),
            "--sdist".into(),
            s(&work.join("rhino3dm-8.35.0.tar.gz")),
            "--pic-build".into(),
            s(&pic),
            "--python".into(),
            s(py),
            "--python-include".into(),
            s(include),
            "--core".into(),
            s(core),
            "--rust-check".into(),
            s(checker),
            "--output-root".into(),
            s(&qualified),
            "--compact-fixture".into(),
            s(&fixture),
            "--compact-checker".into(),
            s(&bins.join("compact-observer-check")),
            "--compact-bounds-checker".into(),
            s(&bins.join("model_bounds")),
        ],
        false,
    );
    let mut receipts: Vec<_> = fs::read_dir(&qualified)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    receipts.sort();
    assert_eq!(receipts.len(), 1, "qualification output must be fresh");
    let library = receipts[0].join("control/_narwhal_document_observer.so");
    for (mutation, case) in [
        ("legacy-route", "test_compact_route_and_pinned_lifetime"),
        ("omit-core-admission", "test_opt_in_and_bad_source_contract"),
        (
            "omit-restore-recovery",
            "test_failed_final_restore_scan_recovers_pre_edit_document",
        ),
    ] {
        run(
            root,
            &out.join(format!("{mutation}-RED.log")),
            180,
            &[
                s(py),
                "-B".into(),
                s(&root.join("spike/test_document_registry_compact.py")),
                "--library".into(),
                s(&library),
                "--core".into(),
                s(core),
                "--fixture".into(),
                s(&fixture),
                "--bounds-checker".into(),
                s(&bins.join("model_bounds")),
                "--mutation".into(),
                mutation.into(),
                "--case".into(),
                case.into(),
            ],
            true,
        );
    }
    run(
        root,
        &out.join("restored-model.log"),
        180,
        &[
            s(py),
            "-B".into(),
            s(&root.join("spike/test_document_registry_compact.py")),
            "--library".into(),
            s(&library),
            "--core".into(),
            s(core),
            "--fixture".into(),
            s(&fixture),
            "--bounds-checker".into(),
            s(&bins.join("model_bounds")),
        ],
        false,
    );
    println!(
        "Compact qualification complete; opt-in only; no hard resource isolation or default activation claim"
    );
}
