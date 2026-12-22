//! Pure command-shape, argument, platform-tag, and mutation-anchor tests for observer
//! qualification; no compiler or host runtime is run.
//! Replaces `spike/test_document_observer_qualify.py` with equivalent Rust coverage.

use compact_observer_check::qualify_cmd::{
    self, LinuxCompileInputs, MUTATIONS, ParseOutcome, WINDOWS_LIBRARY, WINDOWS_SYSTEM_LIBS,
    bounded_command, link_inputs, linux_compile_command, parse_qualify_args, platform_tag_for,
    windows_compile_command,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const VCVARS: &str = r"C:\VS\VC\Auxiliary\Build\vcvars64.bat";
const SOURCE_TREE: &str = r"C:\narwhal\sdist\rhino3dm-8.35.0";
const WORK: &str = r"C:\work\control";
const OPENNURBS: &str = r"C:\build\opennurbs";
const PYTHON_LIB: &str = r"C:\Py\libs\python313.lib";
const PYTHON_INCLUDE: &str = r"C:\Py\include";

fn default_windows_cmd(vcvars: &str) -> String {
    windows_compile_command(
        &format!(r"{WORK}\observer.cpp"),
        &format!(r"{WORK}\{WINDOWS_LIBRARY}"),
        vcvars,
        PYTHON_INCLUDE,
        SOURCE_TREE,
        OPENNURBS,
        PYTHON_LIB,
    )
}

#[test]
fn windows_is_one_cmd_line_that_runs_vcvars_then_msvc_md_compile() {
    let command = default_windows_cmd(VCVARS);
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let expected_vcvars = format!("\"{VCVARS}\"");
    assert_eq!(
        &tokens[..7],
        &[
            "cmd",
            "/d",
            "/c",
            "call",
            expected_vcvars.as_str(),
            "&&",
            "cl"
        ]
    );
    for flag in [
        "/nologo",
        "/LD",
        "/MD",
        "/O2",
        "/EHsc",
        "/std:c++17",
        "/bigobj",
        "/DNOMINMAX",
        "/DUNICODE",
        "/D_UNICODE",
        "/link",
    ] {
        assert!(tokens.contains(&flag), "missing {flag} in {command}");
    }
    for bad in ["/MT", "/MDd", "/MTd"] {
        assert!(!tokens.contains(&bad), "unexpected {bad} in {command}");
    }
}

#[test]
fn windows_output_is_pyd_and_object_stays_in_variant_directory() {
    let command = default_windows_cmd(VCVARS);
    let tokens: Vec<&str> = command.split_whitespace().collect();
    assert!(tokens.contains(&r#""/OUT:C:\work\control\_narwhal_document_observer.pyd""#));
    assert!(tokens.contains(&r#""/FoC:\work\control\_narwhal_document_observer.obj""#));
    assert!(tokens.contains(&r#""C:\work\control\observer.cpp""#));
}

#[test]
fn windows_links_opennurbs_zlib_python_and_system_libraries() {
    let command = default_windows_cmd(VCVARS);
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let names: Vec<&str> = tokens
        .iter()
        .map(|t| t.trim_matches('"').rsplit('\\').next().unwrap_or(t))
        .collect();
    for name in ["opennurbsStatic.lib", "zlib.lib", "python313.lib"]
        .into_iter()
        .chain(WINDOWS_SYSTEM_LIBS.iter().copied())
    {
        assert!(names.contains(&name), "missing {name}");
    }
    assert!(tokens.contains(&r#""C:\build\opennurbs\opennurbsStatic.lib""#));
    assert!(tokens.contains(&r#""C:\Py\libs\python313.lib""#));
}

#[test]
fn windows_include_paths_cover_python_bindings_pybind11_and_opennurbs() {
    let command = default_windows_cmd(VCVARS);
    let tokens: Vec<&str> = command.split_whitespace().collect();
    for include in [
        r"C:\Py\include",
        r"C:\narwhal\sdist\rhino3dm-8.35.0\src\bindings",
        r"C:\narwhal\sdist\rhino3dm-8.35.0\src\lib\pybind11\include",
        r"C:\narwhal\sdist\rhino3dm-8.35.0\src\lib\opennurbs",
    ] {
        let expected = format!("\"/I{include}\"");
        assert!(tokens.contains(&expected.as_str()), "missing {expected}");
    }
}

#[test]
fn no_linux_wrappers_or_gcc_flags_leak_into_windows_line() {
    let command = default_windows_cmd(VCVARS);
    for word in ["systemd-run", "flock", "timeout", "g++", "-fPIC", ".a\""] {
        assert!(!command.contains(word), "unexpected {word}");
    }
}

#[test]
fn vcvars_path_with_spaces_stays_one_quoted_argument() {
    let command = default_windows_cmd(r"C:\Program Files\VS\vcvars64.bat");
    assert!(command.contains(r#"cmd /d /c call "C:\Program Files\VS\vcvars64.bat" &&"#));
}

#[test]
fn linux_gcc_compile_command_links_origin_relative_native_abi() {
    let base = Path::new("/opt/nw-observer-fixture");
    let python_include = base.join("python/include");
    let source_tree = base.join("sdist");
    let candidate = base.join("control/observer.cpp");
    let library = base.join("control/_narwhal_document_observer.so");
    let archives = vec![
        base.join("pic/libopennurbsStatic.a"),
        base.join("pic/zlib/libzlib.a"),
    ];
    let lock_dir = Path::new("/var/tmp/nw-test-locks");
    let command = linux_compile_command(&LinuxCompileInputs {
        candidate_source: &candidate,
        library: &library,
        python_include: &python_include,
        source_tree: &source_tree,
        archives: &archives,
        root: base,
        lock_dir,
        mode_override: Some("systemd"),
    });
    let expected_lock = lock_dir
        .join("narwhal3d-heavy-build.lock")
        .to_string_lossy()
        .into_owned();
    let resolve = |p: &Path| {
        fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .into_owned()
    };
    assert_eq!(
        command,
        vec![
            "flock",
            "-s",
            "-w",
            "120",
            expected_lock.as_str(),
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            "-p",
            "MemoryMax=1024M",
            "-p",
            "MemorySwapMax=0",
            "timeout",
            "--kill-after=5s",
            "120s",
            "g++",
            "-std=c++17",
            "-O2",
            "-fPIC",
            "-shared",
            "-fvisibility=hidden",
            "-Wl,--exclude-libs,ALL",
            &format!("-I{}", resolve(&python_include)),
            &format!("-I{}", resolve(&source_tree.join("src/bindings"))),
            &format!(
                "-I{}",
                resolve(&source_tree.join("src/lib/pybind11/include"))
            ),
            &format!("-I{}", resolve(&base.join("native/document_observer"))),
            &resolve(&candidate),
            "-Wl,--start-group",
            &resolve(&archives[0]),
            &resolve(&archives[1]),
            "-Wl,--end-group",
            "-lpthread",
            &format!("-L{}", resolve(library.parent().unwrap())),
            "-lnarwhal_document_observer",
            "-Wl,-rpath,$ORIGIN",
            "-o",
            &resolve(&library),
        ]
    );
}

#[test]
fn bounded_wrapper_is_unchanged_on_linux_and_noop_on_windows() {
    let root = Path::new("/opt/nw-root");
    let inner = vec!["py".to_string(), "-B".to_string()];
    assert_eq!(
        bounded_command(false, root, 30, &inner, Some("systemd")),
        vec![
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            "-p",
            "MemoryMax=1024M",
            "-p",
            "MemorySwapMax=0",
            "timeout",
            "--kill-after=5s",
            "30s",
            "py",
            "-B",
        ]
    );
    assert_eq!(
        bounded_command(true, root, 30, &inner, Some("systemd")),
        inner
    );
}

fn base_args() -> Vec<String> {
    [
        "--source-tree",
        SOURCE_TREE,
        "--sdist",
        "sdist.tar.gz",
        "--python",
        "python.exe",
        "--rust-check",
        "rust",
        "--python-include",
        PYTHON_INCLUDE,
        "--output-root",
        "out",
        "--core",
        "core.dll",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

#[test]
fn link_inputs_cover_windows_and_linux_requirements() {
    let mut win_raw = base_args();
    win_raw.extend(
        [
            "--vcvars",
            VCVARS,
            "--opennurbs-lib-dir",
            OPENNURBS,
            "--python-lib",
            PYTHON_LIB,
        ]
        .into_iter()
        .map(String::from),
    );
    let ParseOutcome::Parsed(win_args) = parse_qualify_args(&win_raw, true).unwrap() else {
        panic!("expected parsed args");
    };
    let win_links = link_inputs(&win_args, true).unwrap();
    assert_eq!(
        win_links.archives,
        vec![
            PathBuf::from(OPENNURBS).join("opennurbsStatic.lib"),
            PathBuf::from(OPENNURBS).join("zlib.lib"),
            PathBuf::from(PYTHON_LIB),
        ]
    );
    assert!(win_links.needed.contains(&PathBuf::from(VCVARS)));

    let mut lin_raw = base_args();
    lin_raw.extend(["--pic-build", "/pic"].into_iter().map(String::from));
    let ParseOutcome::Parsed(lin_args) = parse_qualify_args(&lin_raw, false).unwrap() else {
        panic!("expected parsed args");
    };
    let lin_links = link_inputs(&lin_args, false).unwrap();
    assert_eq!(
        lin_links.archives[0],
        PathBuf::from("/pic").join("libopennurbsStatic.a")
    );
    assert!(!lin_links.needed.contains(&PathBuf::from(VCVARS)));
}

#[test]
fn windows_and_linux_platform_tags() {
    assert_eq!(platform_tag_for("win32", "AMD64"), "windows-x86_64");
    assert_eq!(platform_tag_for("windows", "x86_64"), "windows-x86_64");
    assert_eq!(platform_tag_for("linux", "x86_64"), "linux-x86_64");
}

#[test]
fn argument_validation_enforces_windows_and_linux_flags() {
    let mut with_pic = base_args();
    with_pic.extend(["--pic-build", "pic"].into_iter().map(String::from));
    assert!(parse_qualify_args(&with_pic, true).is_err());

    let mut missing_py_lib = base_args();
    missing_py_lib.extend(
        ["--vcvars", "v.bat", "--opennurbs-lib-dir", "lib"]
            .into_iter()
            .map(String::from),
    );
    assert!(parse_qualify_args(&missing_py_lib, true).is_err());

    assert!(parse_qualify_args(&base_args(), false).is_err());
}

#[test]
fn observer_qualify_help_parses_and_lists_all_platform_options() {
    let bin = Path::new(env!("CARGO_BIN_EXE_observer-qualify"));
    let result = Command::new(bin).arg("--help").output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = String::from_utf8_lossy(&result.stdout);
    for option in [
        "--vcvars",
        "--opennurbs-lib-dir",
        "--python-lib",
        "--pic-build",
    ] {
        assert!(stdout.contains(option), "missing {option} in --help");
    }
    assert!(qualify_cmd::QUALIFY_USAGE.contains("--mutations"));
}

#[test]
fn every_mutation_anchor_is_unique_in_shared_observer_cpp() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let source =
        qualify_cmd::read_source_text(&repo_root.join("native/document_observer/observer.cpp"))
            .unwrap();
    // The NWIDX02/master-binding variants are required by name, so they cannot be
    // dropped by lowering a count.
    for label in [
        "omit-master-key",
        "master-key-case-sensitive",
        "masters-lists-everything",
    ] {
        assert!(
            MUTATIONS.iter().any(|m| m.label == label
                && m.case == "test_index_and_masters_carry_the_master_key_the_geometry_names"),
            "missing master-binding mutation: {label}"
        );
    }
    // Each compact-witness mutant is required by name as well.
    for label in [
        "compact-omit-attributes",
        "compact-spool-not-reset",
        "compact-memory-hash-short",
    ] {
        assert!(
            MUTATIONS.iter().any(|m| m.label == label
                && m.case == "test_compact_witness_matches_legacy_and_detects_each_change"),
            "missing compact-witness mutation: {label}"
        );
    }
    // Each NWOBS02 digest-field mutant is required by name as well.
    for label in [
        "digest-budget-ignored",
        "digest-field-refused",
        "digest-length-wrong",
        "digest-copy-kept",
    ] {
        assert!(
            MUTATIONS
                .iter()
                .any(|m| m.label == label
                    && m.case == "test_fields_past_16_mib_are_carried_as_sha256"),
            "missing digest-field mutation: {label}"
        );
    }
    assert_eq!(MUTATIONS.len(), 23);
    let host_suite =
        fs::read_to_string(repo_root.join("spike/test_document_registry_observer.py")).unwrap();
    for m in MUTATIONS {
        assert!(
            host_suite.contains(&format!("def {}(", m.case)),
            "mutation {} names a missing host case: {}",
            m.label,
            m.case
        );
        assert_eq!(
            source.matches(m.old).count(),
            1,
            "mutation anchor not unique: {}",
            m.label
        );
    }
}

#[test]
fn mutation_anchors_match_a_crlf_checkout() {
    let multi_line: Vec<_> = MUTATIONS.iter().filter(|m| m.old.contains('\n')).collect();
    assert!(!multi_line.is_empty());
    let path = std::env::temp_dir().join(format!("observer-crlf-{}.cpp", std::process::id()));
    for m in multi_line {
        fs::write(&path, m.old.replace('\n', "\r\n")).unwrap();
        let source = qualify_cmd::read_source_text(&path).unwrap();
        assert_eq!(source.matches(m.old).count(), 1, "{}", m.label);
    }
    fs::remove_file(&path).unwrap();
}

#[test]
fn strip_verbatim_prefix_removes_windows_extended_prefix() {
    assert_eq!(
        qualify_cmd::strip_verbatim_prefix(r"\\?\C:\work\control\observer.cpp"),
        r"C:\work\control\observer.cpp"
    );
    assert_eq!(
        qualify_cmd::strip_verbatim_prefix(r"\\?\UNC\server\share\file.lib"),
        r"\\server\share\file.lib"
    );
    assert_eq!(
        qualify_cmd::strip_verbatim_prefix("/opt/nw-observer-fixture"),
        "/opt/nw-observer-fixture"
    );
}

#[test]
fn lifetime_sdk_mutation_anchors_are_unique_in_lifetime_rs() {
    let lifetime_src =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lifetime.rs")).unwrap();
    for anchor in [
        "staging::validate(\n        &root,\n        core_parent,\n        \"linux-x86_64\",\n        Some(lib_parent),\n        Some(&args.core),\n        &args.sdk_source,\n    )?;",
        "let expected_host = staging::selected_host(\"linux-x86_64\", &args.sdk_source)?;",
        "let proof_host_sha256 = record_host_sha.clone();",
        "staging::stage(\n                &root,\n                core_parent,\n                &assembly,\n                \"linux-x86_64\",\n                Some(&pair),\n                Some(&args.core),\n                &args.sdk_source,\n            )?;",
    ] {
        assert_eq!(
            lifetime_src.matches(anchor).count(),
            1,
            "lifetime anchor not unique: {anchor}"
        );
    }
}

#[test]
fn lifetime_children_prove_on_the_legacy_row_route() {
    let env = compact_observer_check::lifetime::lifetime_child_env("/opt/core.so");
    assert_eq!(
        env.iter()
            .map(|(k, v)| (*k, v.as_str()))
            .collect::<Vec<_>>(),
        [
            ("NARWHAL_APPLICATION_CORE", "/opt/core.so"),
            ("NARWHAL_HISTORY_CORE", "/opt/core.so"),
            ("NARWHAL_COMPACT_OBSERVER", "0"),
        ]
    );
    let lifetime_src =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lifetime.rs")).unwrap();
    assert_eq!(
        lifetime_src
            .matches("cmd.envs(lifetime_child_env(&core_env));")
            .count(),
        1
    );
}

#[test]
fn native_pic_root_is_independent_of_receipt_map_order() {
    let archives = [
        PathBuf::from("/pic/android_uuid/libandroid_uuid.a"),
        PathBuf::from("/pic/libopennurbsStatic.a"),
        PathBuf::from("/pic/zlib/libzlib.a"),
    ];
    assert_eq!(
        qualify_cmd::native_pic_directory(&archives).unwrap(),
        Path::new("/pic")
    );
    assert!(qualify_cmd::native_pic_directory(&archives[..1]).is_err());
}
