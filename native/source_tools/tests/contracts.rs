use narwhal_source_tools::*;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
fn root() -> PathBuf {
    if let Some(p) = std::env::var_os("NARWHAL_SOURCE_TEST_ROOT") {
        return p.into();
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "source-tools-contract-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn put(&self, name: &str, data: &[u8]) {
        let p = self.0.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}
fn one(path: &str, data: &[u8]) -> Entries {
    Entries::from([(path.into(), ("100644".into(), data.to_vec()))])
}
fn audit(path: &str, data: &[u8]) -> Vec<String> {
    audit_entries(&root(), &one(path, data), false, &config())
}
#[test]
fn compiler_and_unicode() {
    let r = root();
    assert!(python_sdk::validate(&r, b"return 1\n", "scope.py").is_err());
    assert!(python_sdk::parse(&r, b"return 1\n", "scope.py").is_ok());
    assert!(python_sdk::validate(&r, b"# coding: latin1\nx = '\xe9'\n", "latin.py").is_ok());
    assert!(audit("broken.py", b"def broken(:\n")
        .iter()
        .any(|e| e.contains("does not compile")));
    assert!(python_sdk::parse(&r, b"x=1\0", "nul.py").is_err())
}
#[test]
fn privacy_secrets_and_modes() {
    for text in [
        ["Ow", "ner: private"].concat(),
        ["gh", "p_private"].concat(),
        ["github_", "pat_private"].concat(),
        ["AK", "IAprivate"].concat(),
        ["-----BEGIN PRIVATE ", "KEY-----"].concat(),
        ["G-", "112 private"].concat(),
        ["rhi", "no private"].concat(),
    ] {
        assert!(!audit("notes.txt", text.as_bytes()).is_empty(), "{text}")
    }
    assert!(audit("notes.txt", b"normal public text").is_empty());
    let mut entries = one("run_tests.sh", b"#!/bin/sh\n");
    assert!(audit_entries(&root(), &entries, false, &config())
        .iter()
        .any(|e| e.contains("not executable")));
    entries.get_mut("run_tests.sh").unwrap().0 = "100755".into();
    assert!(audit_entries(&root(), &entries, false, &config()).is_empty());
    entries = one("escape", b"../private");
    entries.get_mut("escape").unwrap().0 = "120000".into();
    assert!(audit_entries(&root(), &entries, false, &config())
        .iter()
        .any(|e| e.contains("symlinks")));
}
#[test]
fn owner_index_identifiers_are_code_only() {
    let r = root();
    let c = config();
    let own = ["own", "er"].concat();
    let code = format!("pub struct S {{\n    pub {own}: Vec<u32>,\n}}\nfn f({own}: u32) {{}}\npub const REF_{}: i32 = 3;\n", own.to_uppercase());
    let prose = format!("// {own}: said so\n");
    let listed = "native/narwhal_host/src/tess.rs";
    let got = audit_entries(&r, &one(listed, code.as_bytes()), false, &c);
    assert!(got.is_empty(), "{got:?}");
    assert!(!audit_entries(&r, &one(listed, prose.as_bytes()), false, &c).is_empty());
    assert!(!audit_entries(
        &r,
        &one("native/other/src/lib.rs", code.as_bytes()),
        false,
        &c
    )
    .is_empty());
}
#[test]
fn syntactic_provenance() {
    let r = root();
    let c = config();
    for (path,subject) in [("narwhal3d/native_transcript.py","class subject:\n pass\n"),("spike/test_ui_transcript_model.py","with manager() as subject:\n pass\n"),("native/ui_core/src/transcript_ffi.rs","struct Snapshot { subject: u64, }\nfn reply(handle: u64, subject: &Transcript) -> Reply {}\nfn f() {let x=Snapshot {subject: handle,};}")]{let blob=subject.replace("subject",if path.starts_with("narwhal"){"Owner"}else{"owner"}).into_bytes();assert!(audit_entries(&r,&one(path,&blob),false,&c).is_empty());assert_eq!(code_provenance_scan(&r,path,&blob).len(),blob.len());assert!(!audit_entries(&r,&one(if path.ends_with(".py"){"other.py"}else{"other.rs"},&blob),false,&c).is_empty());}
}
#[test]
fn provenance_is_not_whole_file_exemption() {
    for subject in [
        "// subject: u64",
        "/* struct Snapshot {subject: u64,} */",
        "/* outer /* nested */ struct Snapshot {subject: u64,} */",
        r#"const S: &str="struct Snapshot {subject: u64,}";"#,
        r####"const S: &str=r###"struct Snapshot {subject: u64,}"###;"####,
        "struct Snapshot {subject: u64, // subject: private\n}",
        "struct Other {subject: u64,}",
        "struct Snapshot {subject: i32,}",
        "fn other(handle:u64, subject: &Transcript)->Reply{}",
        "fn f(){let x=Snapshot {subject: other_handle,};}",
    ] {
        let b = subject.replace("subject", "owner");
        assert!(
            audit("native/ui_core/src/transcript_ffi.rs", b.as_bytes())
                .iter()
                .any(|e| e.contains("private/legacy")),
            "{subject}"
        )
    }
}
#[test]
fn exact_legal_attribution() {
    let r = root();
    for p in [
        "native/application_core/src/ordinal_map.rs",
        "native/application_core/generate_ordinal.rs",
        "native/application_core/OPENNURBS_LICENSE",
    ] {
        let b = fs::read(r.join(p)).unwrap();
        assert!(audit(p, &b).is_empty());
        let mut marked = b.clone();
        marked.extend(["\nRhi", "no private implementation\n"].concat().as_bytes());
        assert!(!audit(p, &marked).is_empty());
        assert!(!audit("notes.txt", &b).is_empty());
    }
}
/// The ACI palette is copied data from ezdxf (MIT): the notice must ship and the table must point at it.
#[test]
fn copied_ezdxf_aci_table_keeps_its_mit_notice() {
    let r = root();
    let notices = fs::read_to_string(r.join("THIRD_PARTY_NOTICES")).unwrap();
    for term in [
        "ezdxf 1.4.5 (ACI colour table data)",
        "DXF_DEFAULT_PAPERSPACE_COLORS",
        "Copyright (c) 2020 Manfred Moitzi",
        "The above copyright notice and this permission notice shall be included in all",
        "THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND",
    ] {
        assert!(notices.contains(term), "THIRD_PARTY_NOTICES lacks {term:?}");
    }
    let table = fs::read_to_string(r.join("native/pure_core/src/aci_colors.rs")).unwrap();
    for term in [
        "ezdxf",
        "Manfred Moitzi",
        "MIT licence",
        "THIRD_PARTY_NOTICES",
    ] {
        assert!(table.contains(term), "aci_colors.rs lacks {term:?}");
    }
}
#[test]
fn archive_refusal() {
    let c = config();
    for p in [
        "legacy/x.py",
        "app/Legacy.zip",
        "narwhal3d/legacy/x.py",
        "Contents/Resources/app/legacy/x.py",
        "runtime/bin/retired-python-old/core.so",
        "spike/fixtures/textfield_168212d4.py",
    ] {
        assert!(retirement_path_problem(p).is_some());
        assert!(path_problem(p, &c).is_some());
        assert!(!audit(p, b"safe").is_empty())
    }
    for b in [
        b"import legacy.old\n".as_slice(),
        b"from . import legacy\n",
        b"p='legacy/retired-python-old/x'\n",
        b"\x7fELF\0legacy/retired-python-old/x\0",
    ] {
        assert!(runtime_archive_problem(&root(), b).is_some());
        assert!(!audit("app/narwhal3d/native/payload.so", b).is_empty());
    }
    assert!(runtime_archive_problem(&root(), b"from . import native_history\n").is_none())
}
// #790: archive-path, runtime-payload and selection assertions retired from
// spike/test_native_only_policy.py. `archive_refusal` above and
// `selection_refuses_nested_archive` already hold the other rows.
#[test]
fn test_28_archive_paths_are_refused_and_similar_names_are_not() {
    for path in [
        "legacy/retired-python-old/ui/notes.md",
        "app/narwhal3d/legacy/x.py",
        "usr/lib/narwhal3d/legacy/x.py",
        "runtime/linux-x86_64/bin/retired-python-old/core.so",
        "app\\narwhal3d\\legacy\\x.py",
    ] {
        assert!(retirement_path_problem(path).is_some(), "{path}");
        assert!(!audit(path, b"safe\n").is_empty(), "{path}");
    }
    for path in [
        "narwhal3d/native_textfield.py",
        HOST_DATA,
        "narwhal3d/legacy_units.py",
        "docs/not-legacy/x.md",
        "spike/fixtures/Textfield_168212d4.py",
    ] {
        assert_eq!(retirement_path_problem(path), None, "{path}");
    }
}

#[test]
fn test_28_runtime_payloads_may_not_name_the_archive() {
    for blob in [
        b"from legacy import old\n".as_slice(),
        b"p = root / \"legacy\" / \"retired-python-old\"\n",
        b"p = \"legacy/retired-python-old/undo.py\"\n",
        b"p = b\"legacy/undo.py\"\n",
    ] {
        let label = String::from_utf8_lossy(blob);
        assert!(runtime_archive_problem(&root(), blob).is_some(), "{label}");
        assert!(
            !audit("app/narwhal3d/native/payload.so", blob).is_empty(),
            "{label}"
        );
    }
    for blob in [
        b"\x7fELF\0normal artifact\0".as_slice(),
        b"from . import legacy_units\n",
    ] {
        let problem = runtime_archive_problem(&root(), blob);
        assert_eq!(problem, None, "{}", String::from_utf8_lossy(blob));
    }
}

#[test]
fn test_28_the_root_archive_is_ignored_by_git_and_by_analysis() {
    let ignored = |rules: &str| {
        let tmp = Scratch::new();
        git(&tmp.0, &["init", "--quiet"]);
        tmp.put(".gitignore", rules.as_bytes());
        Command::new("git")
            .args(["check-ignore", "--no-index", "--quiet"])
            .arg("legacy/retired-python-old/closure/MANIFEST.json")
            .current_dir(&tmp.0)
            .status()
            .unwrap()
            .code()
    };
    let rules = fs::read_to_string(root().join(".gitignore")).unwrap();
    assert_eq!(ignored(&rules), Some(0));
    // Only the anchored rule hides the archive: without it Git would offer the files.
    let without: Vec<_> = rules.lines().filter(|l| *l != "/legacy/").collect();
    assert_eq!(without.len() + 1, rules.lines().count());
    assert_eq!(ignored(&without.join("\n")), Some(1));

    let analysis = fs::read(root().join("pyrightconfig.json")).unwrap();
    let analysis: Value = serde_json::from_slice(&analysis).unwrap();
    let excluded = strings(&analysis["exclude"]);
    for path in ["legacy", "tmp", "native/**/target"] {
        assert!(excluded.iter().any(|p| p == path), "{path}");
    }
}

#[test]
fn test_28_selection_leaves_out_the_root_archive_and_changes_nothing() {
    let tmp = Scratch::new();
    let mut c = config();
    for k in [
        "LAUNCH_FILES",
        "WELCOME_FILES",
        "NATIVE_FILES",
        "RUNTIME_FILES",
        "PATCH_FILES",
        "SCRIPT_FILES",
        "TEST_FILES",
    ] {
        c[k] = json!([]);
    }
    c["ROOT_FILES"] = json!(["README.md"]);
    for dir in [
        "narwhal3d",
        "packaging",
        "licenses",
        ".github",
        "artwork",
        "native/vendor/tracedraw",
        "native/picture_trace",
    ] {
        fs::create_dir_all(tmp.0.join(dir)).unwrap();
    }
    tmp.put("README.md", b"public\n");
    tmp.put("legacy/old.py", b"local only\n");
    git(&tmp.0, &["init", "--quiet"]);
    git(&tmp.0, &["add", "README.md"]);
    let index = fs::read(tmp.0.join(".git/index")).unwrap();
    assert_eq!(public_files(&tmp.0, &c).unwrap(), ["README.md"]);
    tmp.put("narwhal3d/legacy/old.py", b"local only\n");
    let refusal = public_files(&tmp.0, &c).unwrap_err();
    assert!(refusal.contains("narwhal3d/legacy/old.py"), "{refusal}");
    assert_eq!(fs::read(tmp.0.join(".git/index")).unwrap(), index);
}

#[test]
fn recursive_import_closure() {
    let r = root();
    let c = config();
    let e = Entries::from([
        (
            "run_tests.sh".into(),
            (
                "100755".into(),
                b"if true; then\n bash spike/unlisted.sh\nfi\n".to_vec(),
            ),
        ),
        (
            "spike/unlisted.sh".into(),
            (
                "100755".into(),
                b"python3 spike/test_unlisted.py\n".to_vec(),
            ),
        ),
        (
            "spike/test_unlisted.py".into(),
            ("100644".into(), b"import test_leaf\n".to_vec()),
        ),
        (
            "spike/test_leaf.py".into(),
            ("100644".into(), b"pass\n".to_vec()),
        ),
    ]);
    let found = required_public_paths(&r, &e, &c);
    assert!(e.keys().all(|p| found.contains(p)));
    // Complete the static manifest so these omissions exercise derived closure.
    let mut complete: Entries = strings(&c["REQUIRED"])
        .into_iter()
        .map(|p| (p, ("100644".into(), b"pass\n".to_vec())))
        .collect();
    complete.extend(e.clone());
    for p in e.keys().filter(|p| p.as_str() != "run_tests.sh") {
        let mut m = complete.clone();
        m.remove(p);
        assert!(
            audit_entries(&r, &m, true, &c).contains(&format!("missing required public file: {p}"))
        )
    }
    let e = one(
        "spike/test_ui_helper_probe.py",
        b"from test_release_ui_core import add_transcript_fixture\n",
    );
    let found = required_public_paths(&r, &e, &c);
    assert!(found.contains("scripts/test_release_ui_core.py"));
    assert!(!found.contains("spike/test_release_ui_core.py"));
    let e = one("run_tests.sh", b"# python3 spike/test_comment_only.py\n");
    assert!(!required_public_paths(&r, &e, &c).contains("spike/test_comment_only.py"));
}
#[test]
fn frozen_hash_schema_and_duplicates() {
    let r = root();
    let mut c = config();
    let p = "spike/fixtures/numparse_golden.json";
    let b = fs::read(r.join(p)).unwrap();
    let provenance = c["FROZEN_JSON_FILES"][p].clone();
    assert_eq!(
        serde_json::from_slice::<Value>(&frozen_scan("frozen_json_scan", p, &b, &c).unwrap())
            .unwrap(),
        provenance
    );
    let mut bad = b.clone();
    bad.push(b' ');
    assert!(frozen_scan("frozen_json_scan", p, &bad, &c)
        .unwrap_err()
        .contains("provenance hash"));
    for b in [
        br#"{"15.1.0":"not rows","16.0.0":[]}"#.as_slice(),
        br#"{"15.1.0":[],"15.1.0":[],"16.0.0":[]}"#,
        br#"{"15.1.0":[["x",null,[true,null]]],"16.0.0":[]}"#,
    ] {
        c["FROZEN_JSON_FILES"][p]["sha256"] = sha(b).into();
        assert!(frozen_scan("frozen_json_scan", p, b, &c).is_err());
    }
    let b = b"import json\nDATA=json.loads('[]')\n";
    assert_eq!(
        frozen_scan("frozen_data_scan", "spike/ui_golden_data.py", b, &c).unwrap(),
        b
    );
    let b = [b.as_slice(), ["\n# g", "-9\n"].concat().as_bytes()].concat();
    assert!(!audit("spike/ui_golden_data.py", &b).is_empty());
}
#[test]
fn source_walk_runtime_filter_and_symlinks() {
    let tmp = Scratch::new();
    let c = config();
    for p in [
        "narwhal3d/commands.py",
        "narwhal3d/native/.gitignore",
        "narwhal3d/native/fake.so",
        "narwhal3d/native/fake.dll",
        "narwhal3d/native/fake.dylib",
        "narwhal3d/native/fake.pyd",
        "narwhal3d/native/fake.receipt.json",
        "narwhal3d/native/observer/manifest.json",
        "narwhal3d/kernel/bin/helper",
        "narwhal3d/stray/fake.so",
        "narwhal3d/stray/fake.dll",
        "narwhal3d/stray/fake.dylib",
        "narwhal3d/stray/fake.pyd",
        "narwhal3d/stray/fake.receipt.json",
    ] {
        tmp.put(p, b"fake\n")
    }
    assert_eq!(
        recursive_files(&tmp.0, "narwhal3d", &c).unwrap(),
        ["narwhal3d/commands.py", "narwhal3d/native/.gitignore"]
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/does/not/exist", tmp.0.join("narwhal3d/native/escape"))
            .unwrap();
        assert!(recursive_files(&tmp.0, "narwhal3d", &c)
            .unwrap_err()
            .contains("symlink"));
    }
}
#[test]
fn selection_refuses_nested_archive() {
    let tmp = Scratch::new();
    for p in [
        "narwhal3d",
        "packaging",
        "licenses",
        ".github",
        "artwork",
        "native/vendor/tracedraw",
        "native/picture_trace",
        "legacy",
    ] {
        fs::create_dir_all(tmp.0.join(p)).unwrap()
    }
    tmp.put("legacy/old.py", b"private");
    let mut c = config();
    for k in [
        "ROOT_FILES",
        "LAUNCH_FILES",
        "WELCOME_FILES",
        "NATIVE_FILES",
        "RUNTIME_FILES",
        "PATCH_FILES",
        "SCRIPT_FILES",
        "TEST_FILES",
    ] {
        c[k] = json!([])
    }
    assert!(public_files(&tmp.0, &c).unwrap().is_empty());
    tmp.put("narwhal3d/legacy/x.py", b"private");
    assert!(public_files(&tmp.0, &c)
        .unwrap_err()
        .contains("retired payload"));
    fs::remove_file(tmp.0.join("narwhal3d/legacy/x.py")).unwrap();
    c["ROOT_FILES"] = json!(["legacy/old.py"]);
    assert!(public_files(&tmp.0, &c)
        .unwrap_err()
        .contains("retired payload"));
}
fn git(root: &Path, args: &[&str]) -> Vec<u8> {
    let o = Command::new("git")
        .arg("--no-pager")
        .args(args)
        .current_dir(root)
        .env("GIT_EDITOR", "true")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{:?}: {}",
        args,
        String::from_utf8_lossy(&o.stderr)
    );
    o.stdout
}
#[test]
fn root_export_preserves_index_and_history() {
    let tmp = Scratch::new();
    git(&tmp.0, &["init", "--quiet"]);
    tmp.put("safe.txt", b"public\n");
    tmp.put("private.txt", b"local\n");
    git(&tmp.0, &["add", "private.txt"]);
    let before = git(&tmp.0, &["ls-files", "--stage"]);
    let mut c = config();
    c["REQUIRED"] = json!(["safe.txt"]);
    c["REQUIRED_EXECUTABLES"] = json!([]);
    c["REQUIRED_CONTENT"] = json!({});
    c["BRANCH"] = json!("public-test");
    let commit = commit_root(&tmp.0, &["safe.txt".into()], "root", 1790000000, &c).unwrap();
    assert!(root_commit_problem(&tmp.0, &commit).unwrap().is_none());
    assert_eq!(
        git_entries(&tmp.0, &commit).unwrap(),
        one("safe.txt", b"public\n")
    );
    assert_eq!(git(&tmp.0, &["ls-files", "--stage"]), before);
    assert!(
        commit_root(&tmp.0, &["safe.txt".into()], "root", 1790000000, &c)
            .unwrap_err()
            .contains("already exists")
    );
    c["BRANCH"] = json!("bad-root");
    tmp.put("safe.txt", ["Ow", "ner: private"].concat().as_bytes());
    assert!(commit_root(&tmp.0, &["safe.txt".into()], "root", 1790000000, &c).is_err());
    let bad = Command::new("git")
        .args(["show-ref", "--verify", "--quiet", "refs/heads/bad-root"])
        .current_dir(&tmp.0)
        .status()
        .unwrap();
    assert!(!bad.success());
    assert_eq!(git(&tmp.0, &["ls-files", "--stage"]), before);
}
#[test]
fn project_and_complete_source_qualification() {
    let r = root();
    let c = config();
    let report = checks::project(&r, &c).unwrap();
    assert_eq!(report["ok"], true, "{report}");
    let report = checks::completeness(&r, &c).unwrap();
    assert_eq!(report["ok"], true, "{report}");
    let report = dispatch(&json!({"op":"self_check","root":r})).unwrap();
    assert_eq!(report["ok"], true, "{report}");
}
#[test]
fn document_assets_links_licenses_and_source_omissions_are_load_bearing() {
    let r = root();
    let c = config();
    let tmp = Scratch::new();
    for p in public_files(&r, &c).unwrap() {
        let from = r.join(&p);
        tmp.put(&p, &fs::read(&from).unwrap());
    }
    let baseline = checks::project(&tmp.0, &c).unwrap();
    assert_eq!(baseline["ok"], true, "{baseline}");
    let cases = [
        ("README.md", "GPL-3.0-or-later", "license removed"),
        ("README.md", "docs/technical-reference.md", "not-public.md"),
        (
            "licenses/TraceDraw-Rust-Dependencies.txt",
            "PACKAGE ",
            "REMOVED ",
        ),
        ("licenses/VectorCraft-MIT.txt", "Permission", "Removed"),
    ];
    for (p, old, new) in cases {
        let path = tmp.0.join(p);
        let before = fs::read_to_string(&path).unwrap();
        let after = before.replacen(old, new, 1);
        assert_ne!(before, after, "missing document mutation anchor: {p}");
        fs::write(&path, after).unwrap();
        let report = checks::project(&tmp.0, &c).unwrap();
        assert_eq!(report["ok"], false, "document mutation survived: {p}");
        fs::write(&path, &before).unwrap();
        assert_eq!(checks::project(&tmp.0, &c).unwrap()["ok"], true);
    }
    let path = tmp.0.join("docs/images/workspace-light.png");
    let before = fs::read(&path).unwrap();
    fs::write(&path, &before[..before.len() - 12]).unwrap();
    assert_eq!(checks::project(&tmp.0, &c).unwrap()["ok"], false);
    fs::write(&path, &before).unwrap();
    assert_eq!(checks::project(&tmp.0, &c).unwrap()["ok"], true);
    let mut missing = c.clone();
    let list = strings(&c["NATIVE_FILES"]);
    missing["NATIVE_FILES"] = json!(list
        .into_iter()
        .filter(|p| p != "native/pure_core/src/surface_display.rs")
        .collect::<Vec<_>>());
    let paths = public_files(&r, &missing).unwrap();
    assert!(!paths
        .iter()
        .any(|p| p == "native/pure_core/src/surface_display.rs"));
    let selected = selected_entries(&r, &missing).unwrap();
    assert!(audit_entries(&r, &selected, true, &missing)
        .contains(&"missing required public file: native/pure_core/src/surface_display.rs".into()));
}
#[test]
fn malformed_rpc_and_unavailable_compiler_refuse() {
    let exe = env!("CARGO_BIN_EXE_narwhal-source-tools");
    let output =
        Command::new(exe)
            .arg("rpc")
            .env(
                "NARWHAL_SOURCE_COMPILER_SDK",
                "/nonexistent/compiler-sdk.so",
            )
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                child.stdin.take().unwrap().write_all(
                    br#"{"op":"audit_entries","entries":{},"require_manifest":false}"#,
                )?;
                child.wait_with_output()
            })
            .unwrap();
    assert!(output.status.success());
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        reply["value"].as_array().unwrap().iter().any(|v| v
            .as_str()
            .is_some_and(|s| s.contains("compiler SDK admission failed"))),
        "{reply}"
    );
    assert!(dispatch(&json!({"op":"audit_entries","entries":{"bad":["100644"]}})).is_err());
    assert!(dispatch(&json!({"op":"not_an_operation"})).is_err());
    assert!(
        dispatch(&json!({"op":"audit_entries","entries":{"bad":["100644",{"$bytes":"!!"}]}}))
            .is_err()
    );
    assert!(
        Command::new(exe)
            .args(["create", "--timestamp", "not-a-number"])
            .output()
            .unwrap()
            .status
            .code()
            == Some(2)
    );
    assert!(
        Command::new(exe)
            .args(["audit", "--require-root-commit"])
            .output()
            .unwrap()
            .status
            .code()
            == Some(2)
    );
}
#[test]
#[cfg(unix)]
fn compiled_rpc_ui_export_refuses_recording_child_drift_then_accepts_restored_input() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let exe = env!("CARGO_BIN_EXE_narwhal-source-tools");
    fn rpc(exe: &str, request: &Value) -> Value {
        let mut child = Command::new(exe)
            .arg("rpc")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(request.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
    fn chmod_x(path: &Path) {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Compiled-RPC checks for the narrow transport ops the Python caller uses.
    let reply = rpc(exe, &json!({"op": "ui_clean_env", "home": "/isolated"}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["value"]["HOME"], "/isolated");
    assert_eq!(reply["value"]["NARWHAL3D_THEME"], "light");
    assert_eq!(reply["value"]["PYTHONDONTWRITEBYTECODE"], "1");
    assert!(reply["value"].get("API_KEY").is_none(), "{reply}");
    assert!(reply["value"].get("OPENAI_API_KEY").is_none(), "{reply}");
    assert!(reply["value"].get("PYTHONPATH").is_none(), "{reply}");

    let scratch = Scratch::new();
    let written = scratch.0.join("nested/out.json");
    let reply = rpc(
        exe,
        &json!({"op": "ui_write_json", "path": written.to_str().unwrap(), "value": {"b": 2, "a": 1}}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(
        fs::read_to_string(&written).unwrap(),
        "{\n  \"a\": 1,\n  \"b\": 2\n}\n"
    );

    // Recording-child fixture: a probe python that re-reads the real files on
    // every call, and a fake Blender export child. Offline contract evidence
    // only; it never claims a real host export.
    let root = scratch.0.join("root");
    let source_rel = "narwhal3d/ui_drift.py";
    scratch.put("root/narwhal3d/ui_drift.py", b"# original\n");
    scratch.put(
        "root/scripts/build_ui_bundle.py",
        b"# probe target placeholder\n",
    );
    let preview_rels = [
        "scripts/ui_bundle/index.html",
        "docs/UI_DESIGNER_BUNDLE.md",
        "scripts/ui_bundle/app.js",
        "scripts/ui_bundle/style.css",
        "scripts/ui_bundle/welcome.js",
        "scripts/ui_bundle/welcome.css",
        "scripts/ui_bundle/dialogs.js",
        "scripts/ui_bundle/dialogs.css",
        "scripts/ui_bundle/fonts/Inter.woff2",
        "scripts/ui_bundle/fonts/OFL-1.1.txt",
        "scripts/ui_bundle/fonts/Ubuntu-Light.ttf",
        "scripts/ui_bundle/fonts/UFL.txt",
        "scripts/ui_bundle/fonts/README.md",
        "scripts/ui_bundle/references/workspace-light.png",
    ];
    for rel in preview_rels {
        scratch.put(&format!("root/{rel}"), format!("fixture {rel}").as_bytes());
    }
    let preview_list = preview_rels
        .iter()
        .map(|rel| format!("\"{rel}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let probe = r#"#!/usr/bin/env python3
import base64
import json
import pathlib

root = pathlib.Path.cwd()


def read(rel):
    return (root / rel).read_bytes()


def packet(items):
    return {k: base64.b64encode(v).decode("ascii") for k, v in items.items()}


sources = {"narwhal3d/ui_drift.py": read("narwhal3d/ui_drift.py")}
created = root / "narwhal3d/created_during_export.py"
if created.is_file():
    sources["narwhal3d/created_during_export.py"] = created.read_bytes()
assets = {
    "narwhal3d/icons/v4-panel-ai-assistant.png": b"PNG fixture",
    "narwhal3d/icons/generated-panel-library.png": b"icon panel",
    "artwork/icons/3dface.png": b"artwork fixture",
    "artwork/icons/generated-panel-library.png": b"artwork panel",
}
preview = {rel: read(rel) for rel in [__PREVIEW__]}
symbols = {"narwhal3d/ui_drift.py": [{"name": "f", "line": 1, "end_line": 1, "kind": "FunctionDef"}]}
print(json.dumps({"sources": packet(sources), "assets": packet(assets),
                  "preview": packet(preview), "symbols": symbols}))
"#
    .replace("__PREVIEW__", &preview_list);
    scratch.put("fake-python", probe.as_bytes());
    let fake_python = scratch.0.join("fake-python");
    chmod_x(&fake_python);

    let blender = root.join("tools/blender-patched/blender");
    fs::create_dir_all(blender.parent().unwrap()).unwrap();
    fs::write(
        &blender,
        b"#!/bin/sh\nfor out; do :; done\nmkdir -p \"$out\"\n\
          printf '%s' '{\"categories\":[],\"menus\":[],\"inspector_tabs\":[{\"name\":\"AI settings\"}]}' > \"$out/ui_data.json\"\n\
          if [ -f ./CREATE_DURING_EXPORT ]; then printf '# new source from Main\\n' > narwhal3d/created_during_export.py; fi\n\
          if [ -f ./MUTATE_DURING_EXPORT ]; then printf '# mutated during export\\n' > narwhal3d/ui_drift.py; fi\n\
          echo 'UI DATA EXPORTED: recording-child fixture'\n",
    )
    .unwrap();
    chmod_x(&blender);

    let prepare = |stage: &Path| {
        rpc(
            exe,
            &json!({
                "op": "ui_export_prepare",
                "root": root.to_str().unwrap(),
                "stage": stage.to_str().unwrap(),
                "python": fake_python.to_str().unwrap(),
            }),
        )
    };

    // Producer mutation: the recording export child creates a new source on
    // disk during export. Only the second snapshot comparison catches this
    // (the input-hash recheck covers pre-existing inputs), so removing that
    // comparison must turn this case RED.
    let created_stage = scratch.0.join("created-stage");
    fs::create_dir_all(&created_stage).unwrap();
    scratch.put("root/CREATE_DURING_EXPORT", b"create\n");
    let refused = prepare(&created_stage);
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("changed during export"),
        "{refused}"
    );
    assert!(
        !created_stage.join("MANIFEST.json").exists(),
        "drift must not publish a partial receipt"
    );
    fs::remove_file(root.join("narwhal3d/created_during_export.py")).unwrap();
    fs::remove_file(root.join("CREATE_DURING_EXPORT")).unwrap();

    // Modified input: the recording export child changes a captured input on
    // disk during export. Publication must be refused with no manifest.
    let drift_stage = scratch.0.join("drift-stage");
    fs::create_dir_all(&drift_stage).unwrap();
    scratch.put("root/MUTATE_DURING_EXPORT", b"mutate\n");
    let refused = prepare(&drift_stage);
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("changed during export"),
        "{refused}"
    );
    assert!(
        !drift_stage.join("MANIFEST.json").exists(),
        "drift must not publish a partial receipt"
    );

    // Restored input: the same production prepare path publishes a manifest.
    fs::write(root.join(source_rel), b"# original\n").unwrap();
    fs::remove_file(root.join("MUTATE_DURING_EXPORT")).unwrap();
    let ok_stage = scratch.0.join("ok-stage");
    fs::create_dir_all(&ok_stage).unwrap();
    let accepted = prepare(&ok_stage);
    assert_eq!(accepted["ok"], true, "{accepted}");
    assert_eq!(
        accepted["value"]["export_marker"],
        "UI DATA EXPORTED: recording-child fixture"
    );
    assert!(ok_stage.join("MANIFEST.json").exists());
    assert!(ok_stage.join("data/coverage.json").exists());
    assert_eq!(
        fs::read(ok_stage.join("assets/artwork/icons/3dface.png")).unwrap(),
        b"artwork fixture"
    );
    assert_eq!(
        fs::read(ok_stage.join("assets/artwork/icons/generated-panel-library.png")).unwrap(),
        b"artwork panel"
    );
    assert_eq!(
        fs::read(ok_stage.join("assets/icons/generated-panel-library.png")).unwrap(),
        b"icon panel"
    );
}

#[test]
fn duplicate_keys_cannot_hide_behind_row_count_failure() {
    let mut c = config();
    let p = "spike/fixtures/numparse_golden.json";
    c["FROZEN_JSON_FILES"][p]["rows"] = json!({"15.1.0":0,"16.0.0":0});
    let good = br#"{"15.1.0":[],"16.0.0":[]}"#;
    c["FROZEN_JSON_FILES"][p]["sha256"] = sha(good).into();
    assert!(frozen_scan("frozen_json_scan", p, good, &c).is_ok());
    let duplicate = br#"{"15.1.0":[],"15.1.0":[],"16.0.0":[]}"#;
    c["FROZEN_JSON_FILES"][p]["sha256"] = sha(duplicate).into();
    assert!(frozen_scan("frozen_json_scan", p, duplicate, &c)
        .unwrap_err()
        .contains("duplicate frozen DATA key"));
}
#[test]
fn surrogate_literal_cannot_hide_archive_path() {
    let blob = b"p = 'legacy/\\ud800/file.py'\n";
    assert!(runtime_archive_problem(&root(), blob).is_some());
    assert!(!audit("app/narwhal3d/surrogate.py", blob).is_empty());
}

#[test]
fn wire_preserves_numeric_fixture_sizes_and_byte_payloads() {
    let c = config();
    let fixture = "native/source_tools/fixtures/pure_abi_v1/cases.json";
    let configured = dispatch(&json!({"op":"config","root":root()})).unwrap();
    assert_eq!(
        configured["FROZEN_ABI_FILES"][fixture],
        c["FROZEN_ABI_FILES"][fixture]
    );
    assert!(
        configured["FROZEN_ABI_FILES"][fixture]["bytes"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(wire(&json!({"bytes":"abc"})), json!({"$bytes":"YWJj"}));
    assert_eq!(
        wire(&json!({"bytes_parts":["a","bc"]})),
        json!({"$bytes":"YWJj"})
    );
    assert_eq!(
        wire(&json!({"bytes":123,"sha256":"digest"})),
        json!({"bytes":123,"sha256":"digest"})
    );
}

#[test]
fn native_driver_harness_registration_is_mandatory() {
    let r = root();
    let c = config();
    let case = "finished_lane_harness_order_and_modes";
    assert_eq!(policy::check(&r, &c, case, &json!({})).unwrap()["ok"], true);
    let source = fs::read_to_string(r.join("run_tests.sh")).unwrap();
    let changed = source.replace(
        "scripts/source_tools.sh pure-gate",
        "scripts/check_pure_core.py",
    );
    assert_ne!(source, changed);
    assert!(policy::check(&r, &c, case, &json!({"run_tests.sh":changed})).is_err());
}

#[test]
fn transient_path_scope_is_narrow_and_audit_never_echoes_payloads() {
    let c = config();
    let roots = [
        "narwhal3d",
        "packaging",
        "licenses",
        ".github",
        "artwork",
        "native/vendor/tracedraw",
        "native/picture_trace",
    ];
    let names = [
        ".na.owned.tmp",
        "draft.tmp",
        "DRAFT.TMP",
        ".draft.swp",
        ".draft.swo",
        "draft.bak",
        "draft.py~",
        "#draft.py#",
        ".#draft.py",
    ];
    for directory in roots {
        for name in names {
            let path = format!("{directory}/nested/{name}");
            assert!(transient_publication_problem(&path).is_some(), "{path}");
            assert!(path_problem(&path, &c)
                .unwrap()
                .contains("unreviewed transient"));
            let errors = audit_entries(&root(), &one(&path, b"return 1\n"), false, &c);
            assert_eq!(
                errors,
                vec![format!(
                    "{path}: unreviewed transient file in recursive publication directory"
                )]
            );
        }
    }
    for path in [
        "spike/fixtures/input.tmp",
        "native/pure_core/tests/fixtures/input.bak",
        "native/source_tools/fixtures/input.swp",
        "narwhal3d_extra/file.tmp",
        "licenses_extra/file.tmp",
        "narwhal3d/file.tmp.txt",
        "narwhal3d/bitmap.py",
        "narwhal3d/#literal.py",
        "narwhal3d/.#",
    ] {
        assert!(
            transient_publication_problem(path).is_none(),
            "overbroad guard: {path}"
        );
    }
    for path in [
        "spike/fixtures/input.tmp",
        "native/pure_core/tests/fixtures/input.bak",
    ] {
        assert!(audit_entries(&root(), &one(path, b"synthetic data\n"), false, &c).is_empty());
    }
}

#[test]
fn transient_payload_blocks_selection_audit_and_export_before_git_writes() {
    let c = config();
    let original = root();
    let tmp = Scratch::new();
    // Actual approved PUBLIC files only: no private working tree or private payload is read.
    let selected = public_files(&original, &c).unwrap();
    for name in &selected {
        let path = tmp.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(original.join(name), path).unwrap();
    }
    assert_eq!(public_files(&tmp.0, &c).unwrap(), selected);
    git(&tmp.0, &["init", "--quiet"]);
    tmp.put("baseline.txt", b"fixture baseline\n");
    git(&tmp.0, &["add", "baseline.txt"]);
    git(
        &tmp.0,
        &[
            "-c",
            "user.name=Source tools test",
            "-c",
            "user.email=test@localhost",
            "commit",
            "--quiet",
            "-m",
            "fixture baseline",
        ],
    );
    tmp.put("staged.txt", b"preserve staged work\n");
    git(&tmp.0, &["add", "staged.txt"]);
    let snapshot = || {
        (
            git(&tmp.0, &["rev-parse", "HEAD"]),
            fs::read(tmp.0.join(".git/index")).unwrap(),
            git(
                &tmp.0,
                &["for-each-ref", "--format=%(refname) %(objectname)"],
            ),
            git(&tmp.0, &["count-objects", "-v"]),
        )
    };
    let before = snapshot();
    let roots = [
        "narwhal3d",
        "packaging",
        "licenses",
        ".github",
        "artwork",
        "native/vendor/tracedraw",
        "native/picture_trace",
    ];
    let names = [
        ".na.owned.tmp",
        "draft.tmp",
        "DRAFT.TMP",
        ".draft.swp",
        ".draft.swo",
        "draft.bak",
        "draft.py~",
        "#draft.py#",
        ".#draft.py",
    ];
    let refuse = |error: String, path: &str| {
        assert!(error.contains(path), "missing path: {error}");
        assert!(
            error.contains("unreviewed transient"),
            "wrong refusal: {error}"
        );
        assert!(!error.contains("SYNTHETIC_PAYLOAD"), "payload echoed");
    };
    for directory in roots {
        for name in names {
            let relative = format!("{directory}/{name}");
            let path = tmp.0.join(&relative);
            tmp.put(&relative, b"SYNTHETIC_PAYLOAD\0");
            refuse(public_files(&tmp.0, &c).unwrap_err(), &relative);
            refuse(selected_entries(&tmp.0, &c).unwrap_err(), &relative);
            refuse(filesystem_entries(&tmp.0).unwrap_err(), &relative);
            // An old source list must not let a new transient file bypass selection.
            refuse(
                commit_root(
                    &tmp.0,
                    &selected,
                    "must not create a public commit",
                    1790000000,
                    &c,
                )
                .unwrap_err(),
                &relative,
            );
            let mut explicit = selected.clone();
            explicit.push(relative.clone());
            refuse(
                commit_root(
                    &tmp.0,
                    &explicit,
                    "must not stage a transient",
                    1790000000,
                    &c,
                )
                .unwrap_err(),
                &relative,
            );
            assert_eq!(
                snapshot(),
                before,
                "HEAD/index/refs/object database changed on refusal: {relative}"
            );
            if name == ".na.owned.tmp" {
                // Read permission is unnecessary: all CLI paths refuse before payload I/O.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o0)).unwrap();
                }
                for args in [
                    vec!["list"],
                    vec!["audit"],
                    vec!["create", "--timestamp", "1790000000"],
                ] {
                    let result = Command::new(env!("CARGO_BIN_EXE_narwhal-source-tools"))
                        .args(args)
                        .arg("--root")
                        .arg(&tmp.0)
                        .output()
                        .unwrap();
                    assert!(!result.status.success());
                    let output = String::from_utf8_lossy(&result.stderr);
                    refuse(output.into_owned(), &relative);
                    assert_eq!(snapshot(), before, "CLI changed Git state on refusal");
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
                }
            }
            fs::remove_file(path).unwrap();
            assert_eq!(public_files(&tmp.0, &c).unwrap(), selected);
        }
    }
}

#[test]
fn transient_guard_cannot_be_hidden_by_package_exclusions() {
    let tmp = Scratch::new();
    let mut c = config();
    for directory in [
        "narwhal3d",
        "packaging",
        "licenses",
        ".github",
        "artwork",
        "native/vendor/tracedraw",
        "native/picture_trace",
    ] {
        fs::create_dir_all(tmp.0.join(directory)).unwrap();
    }
    for key in [
        "ROOT_FILES",
        "LAUNCH_FILES",
        "WELCOME_FILES",
        "NATIVE_FILES",
        "RUNTIME_FILES",
        "PATCH_FILES",
        "SCRIPT_FILES",
        "TEST_FILES",
    ] {
        c[key] = json!([]);
    }
    let path = "narwhal3d/.na.owned.tmp";
    tmp.put(path, b"synthetic\n");
    c["PACKAGE_EXCLUDES"] = json!([path]);
    assert!(public_files(&tmp.0, &c).unwrap_err().contains(path));
    fs::remove_file(tmp.0.join(path)).unwrap();
    for ignored in [
        "narwhal3d/target/build.tmp",
        "narwhal3d/__pycache__/cache.tmp",
        "narwhal3d/native/staging.tmp",
        "narwhal3d/kernel/bin/staging.tmp",
    ] {
        tmp.put(ignored, b"build/cache artifact\n");
    }
    assert!(
        public_files(&tmp.0, &c).unwrap().is_empty(),
        "existing recursive build/cache exclusions changed"
    );
    tmp.put(
        "spike/fixtures/input.tmp",
        b"intentional explicit fixture\n",
    );
    c["TEST_FILES"] = json!(["spike/fixtures/input.tmp"]);
    assert_eq!(
        public_files(&tmp.0, &c).unwrap(),
        ["spike/fixtures/input.tmp"]
    );
}

#[test]
fn explicit_required_omissions_precede_compiler_admission_and_unrelated_diagnostics() {
    const CHILD: &str = "NARWHAL_REQUIRED_PREFLIGHT_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // SDK admission is process-global: a fresh child avoids env races and a
        // previously initialized SDK accidentally concealing compiler attempts.
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "explicit_required_omissions_precede_compiler_admission_and_unrelated_diagnostics",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env(
                "NARWHAL_SOURCE_COMPILER_SDK",
                "/nonexistent/preflight-compiler-sdk.so",
            )
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"));
        return;
    }
    let r = root();
    let mut c = config();
    c["REQUIRED"] = json!([
        "missing-z.py",
        "run_tests.sh",
        "missing-a.py",
        "missing-z.py"
    ]);
    let mut entries = one("run_tests.sh", b"python3 spike/test_missing_derived.py\n");
    entries.get_mut("run_tests.sh").unwrap().0 = "100755".into();
    entries.extend(one("broken.py", b"def broken(:\n"));
    assert_eq!(
        audit_entries(&r, &entries, true, &c),
        vec![
            "missing required public file: missing-a.py",
            "missing required public file: missing-z.py",
        ]
    );
    // Without manifest enforcement, or after completing the explicit manifest,
    // the normal audit must still attempt admission and refuse an absent SDK.
    for require_manifest in [false, true] {
        if require_manifest {
            entries.extend(one("missing-a.py", b"pass\n"));
            entries.extend(one("missing-z.py", b"pass\n"));
        }
        let errors = audit_entries(&r, &entries, require_manifest, &c);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].starts_with("compiler SDK admission failed:"),
            "{errors:?}"
        );
    }
}

#[test]
fn complete_static_manifest_still_audits_import_closure_and_source() {
    let r = root();
    let mut c = config();
    let initial = "spike/test_preflight_root.py";
    let middle = "spike/test_preflight_middle.py";
    let leaf = "spike/test_preflight_leaf.py";
    c["REQUIRED"] = json!([initial]);
    let mut entries = one(initial, b"import test_preflight_middle\n");
    entries.extend(one(middle, b"import test_preflight_leaf\n"));
    entries.extend(one(leaf, b"pass\n"));
    assert_eq!(audit_entries(&r, &entries, true, &c), Vec::<String>::new());
    for path in [initial, middle, leaf] {
        let mut missing = entries.clone();
        missing.remove(path);
        assert_eq!(
            audit_entries(&r, &missing, true, &c),
            vec![format!("missing required public file: {path}")]
        );
        assert_eq!(audit_entries(&r, &entries, true, &c), Vec::<String>::new());
    }
    entries.extend(one("broken.py", b"def broken(:\n"));
    assert!(audit_entries(&r, &entries, true, &c)
        .iter()
        .any(|e| e.starts_with("broken.py: Python source does not compile:")));
}

#[test]
fn audit_path_globs_are_compiled_per_policy_not_per_entry() {
    let r = root();
    let mut c = config();
    c["FORBIDDEN_GLOBS"] = json!([
        "spike/generated_*.py",
        "spike/[!a]lock?.rs",
        "spike/unterminated[.rs"
    ]);
    c["ALLOWED_IMAGES"] = json!(["artwork/qualified[0-9].png"]);
    let mut entries = Entries::new();
    for i in 0..4096 {
        entries.extend(one(&format!("spike/qualified_{i:04}.rs"), b"pass\n"));
    }
    let mut expected = Vec::new();
    for path in [
        "spike/generated_fixture.py",
        "spike/block1.rs",
        "spike/alock1.rs",
        "spike/unterminated[.rs",
        "artwork/qualified1.png",
        "artwork/qualifiedx.png",
    ] {
        entries.extend(one(path, b"pass\n"));
        if let Some(problem) = path_problem(path, &c) {
            expected.push(format!("{path}: {problem}"));
        }
    }
    expected.sort();
    assert_eq!(expected.len(), 4);
    let start = std::time::Instant::now();
    let mut actual = audit_entries(&r, &entries, false, &c);
    let elapsed = start.elapsed();
    actual.sort();
    assert_eq!(
        actual, expected,
        "all path refusals and source diagnostics remain live"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "per-entry glob compilation regressed: {elapsed:?}"
    );
    // A changed policy must be evaluated afresh, not reuse earlier audit outcomes.
    c["FORBIDDEN_GLOBS"] = json!(["spike/qualified_*.rs"]);
    let changed = audit_entries(&r, &entries, false, &c);
    assert_eq!(
        changed
            .iter()
            .filter(|e| e.contains("commercial research/mining tool"))
            .count(),
        4096
    );
}

#[test]
fn framed_console_publishes_the_qualified_native_field_measurements() {
    // Native hooks R4: the UI core paints the framed console; the application keeps no
    // painter, and the field's caret and selection come from the qualified text layout.
    let ui = fs::read_to_string(root().join("narwhal3d/ui.py")).unwrap();
    assert!(!ui.contains("def draw_command_bar("));
    assert!(!ui.contains("field.text[:field.caret]"));
    let paint = fs::read_to_string(root().join("native/ui_core/src/cmdbar_paint.rs")).unwrap();
    assert_eq!(
        paint
            .matches("try_caret_xy(&spans, &input, state.caret")
            .count(),
        1
    );
    assert_eq!(
        paint
            .matches("try_selection_rects(&spans, &input, sel")
            .count(),
        1
    );
    assert!(paint.contains("selection_x0: sel_x0,") && paint.contains("caret_x,"));
}

// Transferred from scripts/test_release_ui_core.py (gate 32, B8): the UI host
// loader and the three native host_ui31 files are required public sources, and
// the retired 75 KB Python DATA fixture stays out of the public test set.
const UI31_NATIVE: [&str; 3] = [
    "native/ui_core/tests/host_ui31_integrity.rs",
    "native/ui_core/tests/data/host_ui31.json",
    "native/ui_core/tests/data/host_ui31.provenance.json",
];
fn ui_core_host_sources(c: &Value) -> Result<(), String> {
    let tests = strings(&c["TEST_FILES"]);
    let native = strings(&c["NATIVE_FILES"]);
    if !tests.iter().any(|p| p == "spike/ui_golden_data.py")
        || !root().join("spike/ui_golden_data.py").is_file()
    {
        return Err("UI host loader not public".into());
    }
    for name in UI31_NATIVE {
        if !native.iter().any(|p| p == name) || !root().join(name).is_file() {
            return Err(format!("{name} not public"));
        }
    }
    if tests.iter().any(|p| p == "spike/test_ui_core_golden.py") {
        return Err("retired Python DATA fixture is public".into());
    }
    Ok(())
}
#[test]
fn ui_core_host_sources_public_and_retired_data_fixture_absent() {
    let c = config();
    ui_core_host_sources(&c).unwrap();
    let drop = |key: &str, name: &str| {
        let mut m = c.clone();
        m[key] = Value::Array(
            strings(&c[key])
                .into_iter()
                .filter(|p| p != name)
                .map(Value::from)
                .collect(),
        );
        m
    };
    let mut mutants = vec![drop("TEST_FILES", "spike/ui_golden_data.py")];
    mutants.extend(UI31_NATIVE.iter().map(|n| drop("NATIVE_FILES", n)));
    let mut readmitted = c.clone();
    readmitted["TEST_FILES"] = Value::Array(
        strings(&c["TEST_FILES"])
            .into_iter()
            .chain(["spike/test_ui_core_golden.py".to_string()])
            .map(Value::from)
            .collect(),
    );
    mutants.push(readmitted);
    for (i, m) in mutants.iter().enumerate() {
        assert!(ui_core_host_sources(m).is_err(), "mutant {i} survived");
    }
}

// Transferred from scripts/test_release_application_core.py (gate 32, B8): the
// Windows packaged probe drives a real Point command session, not a symbol check.
fn windows_command_session(text: &str) -> Result<(), String> {
    let start = text
        .find("# Point runs through these exports: drive a real session")
        .ok_or("command-session block missing")?;
    let end = start
        + text[start..]
            .find(r#"raise SystemExit("application-core command-session admission differs")"#)
            .ok_or("command-session refusal missing")?;
    let block = &text[start..end];
    for needle in [
        "native_command.Session(native_command.COMMAND_POINT",
        r#"feed(native_command.INPUT_TEXT, "1,2,3""#,
        r#"("Location of point object:", 2, 1, (1.0, 2.0, 3.0))"#,
    ] {
        if !block.contains(needle) {
            return Err(format!("missing {needle}"));
        }
    }
    Ok(())
}
#[test]
fn windows_build_probe_drives_a_command_session() {
    let text =
        fs::read_to_string(root().join("scripts/build_windows_blender_engineering.ps1")).unwrap();
    windows_command_session(&text).unwrap();
    let mutant = text.replace(
        "native_command.Session(native_command.COMMAND_POINT",
        "None(native_command.COMMAND_POINT",
    );
    assert!(windows_command_session(&mutant).is_err());
}

// Transferred from spike/test_native_tessellate.py: its static AST walk over
// narwhal3d/tessellate.py is now the native policy case below. The dead-code guard
// orchestration is replaced by source-overlay controls here; the real Python
// monkeypatch/delegation, missing-native and ctypes boundary tests stay in the host suite.
const EARCLIP_CASE: &str = "test_contract_earclip_static";
const EARCLIP_SOURCE: &str = "narwhal3d/tessellate.py";
const EARCLIP_RETIRED: [&str; 5] = [
    "_point_in_triangle",
    "_convex_fan",
    "_native_ear_clip",
    "NATIVE_EAR_CLIP_MIN_POINTS",
    "NATIVE_CONCAVE_MIN_POINTS",
];
// The current Python loop covers four wrappers (#752 and #754 added two after the issue was
// written), so the native contract covers all four instead of dropping two assertions.
const EARCLIP_WRAPPERS: [&str; 4] = ["ear_clip", "signed_area", "plane_basis", "project_to_plane"];
const EARCLIP_NODE_TYPES: [&str; 3] = ["For", "While", "BinOp"];
// 5 forbidden symbols + 4 wrappers * 3 forbidden node types.
const EARCLIP_CHECKS: usize = 17;
fn earclip_source(target: Option<(&str, &str)>) -> String {
    let wrappers = [
        ("ear_clip", "poly", "ear_clip(poly)"),
        ("signed_area", "poly", "signed_area(poly)"),
        ("plane_basis", "normal", "plane_basis(normal)"),
        (
            "project_to_plane",
            "points3d, origin, u_axis, v_axis",
            "project_to_plane(points3d, origin, u_axis, v_axis)",
        ),
    ];
    let mut out = String::new();
    for (name, params, call) in wrappers {
        match target {
            Some((target, extra)) if target == name => out.push_str(&format!(
                "def {name}({params}):\n    {extra}\n    return _triangulation_native().{call}\n\n"
            )),
            _ => out.push_str(&format!(
                "def {name}({params}):\n    return _triangulation_native().{call}\n\n"
            )),
        }
    }
    out
}
fn earclip_check(source: &str) -> Result<Value, String> {
    policy::check(
        &root(),
        &config(),
        EARCLIP_CASE,
        &json!({EARCLIP_SOURCE: source}),
    )
}
fn earclip_outcome(source: &str) -> Value {
    earclip_check(source).unwrap()
}
/// Exactly one semantic rejection with the exact label and no dropped checks.
fn assert_earclip_failure(source: &str, label: &str) {
    let v = earclip_outcome(source);
    assert_eq!(v["ok"], false, "{label}: {source}");
    assert_eq!(
        strings(&v["failures"]),
        vec![label.to_string()],
        "{label}: {source}"
    );
    assert_eq!(
        v["passed"].as_u64(),
        Some((EARCLIP_CHECKS - 1) as u64),
        "{label}: {source}"
    );
}
#[test]
fn test_26_earclip_input_registration_is_exact_and_uses_only_the_overlay() {
    let r = root();
    assert_eq!(
        policy::inputs(&r, EARCLIP_CASE).unwrap(),
        vec![EARCLIP_SOURCE.to_string()]
    );
    // The case is registered, not an unknown-name fallback.
    assert!(policy::inputs(&r, "test_contract_earclip_static_absent").is_err());
    // The live source satisfies the contract with the full pinned check count.
    let before = fs::read(r.join(EARCLIP_SOURCE)).unwrap();
    let live = policy::check(&r, &config(), EARCLIP_CASE, &json!({})).unwrap();
    assert_eq!(live["ok"], true, "{:?}", live["failures"]);
    assert_eq!(live["passed"].as_u64(), Some(EARCLIP_CHECKS as u64));
    // An unrelated policy's source cannot change this case's outcome.
    let mixed = policy::check(
        &r,
        &config(),
        EARCLIP_CASE,
        &json!({EARCLIP_SOURCE: earclip_source(None), "run_tests.sh": "not a harness\n"}),
    )
    .unwrap();
    assert_eq!(mixed["ok"], true);
    assert_eq!(mixed["passed"].as_u64(), Some(EARCLIP_CHECKS as u64));
    // Neither the live check nor the overlay check writes application source.
    assert_eq!(fs::read(r.join(EARCLIP_SOURCE)).unwrap(), before);
}
#[test]
fn test_26_earclip_dead_code_function_def_is_rejected() {
    // The exact control from the retired Python guard: a FunctionDef in an unreachable
    // branch is still a FunctionDef node, so the full-AST walk rejects it.
    let source = format!(
        "{}if False:\n    def _point_in_triangle(*args):\n        return False\n",
        earclip_source(None)
    );
    assert_earclip_failure(
        &source,
        &format!("no retired earclip symbol: {EARCLIP_SOURCE}: _point_in_triangle"),
    );
}
#[test]
fn test_26_every_retired_symbol_is_rejected_in_name_and_function_def_positions() {
    let mut cases = 0;
    for symbol in EARCLIP_RETIRED {
        for source in [
            format!("{}x = {symbol}\n", earclip_source(None)),
            format!("{}def {symbol}():\n    pass\n", earclip_source(None)),
        ] {
            assert_earclip_failure(
                &source,
                &format!("no retired earclip symbol: {EARCLIP_SOURCE}: {symbol}"),
            );
            cases += 1;
        }
    }
    assert_eq!(cases, 10);
}
#[test]
fn test_26_comment_and_string_spellings_are_accepted_but_real_nodes_are_not() {
    let mut source = earclip_source(None);
    for symbol in EARCLIP_RETIRED {
        source.push_str(&format!("# {symbol}\nTEXT = '{symbol}'\n"));
    }
    let v = earclip_outcome(&source);
    assert_eq!(v["ok"], true, "{:?}", v["failures"]);
    assert_eq!(v["passed"].as_u64(), Some(EARCLIP_CHECKS as u64));
    // The same file is not exempt once the spelling is a real Name node.
    source.push_str("x = _convex_fan\n");
    assert_earclip_failure(
        &source,
        &format!("no retired earclip symbol: {EARCLIP_SOURCE}: _convex_fan"),
    );
}
#[test]
fn test_26_each_loop_and_binop_in_each_wrapper_is_rejected() {
    let extras = [
        ("For", "for piece in poly:\n        pass"),
        ("While", "while poly:\n        break"),
        ("BinOp", "extra = 1 + 2"),
    ];
    let mut cases = 0;
    for wrapper in EARCLIP_WRAPPERS {
        for (kind, extra) in extras {
            assert_earclip_failure(
                &earclip_source(Some((wrapper, extra))),
                &format!("no {kind} in {wrapper}: {EARCLIP_SOURCE}"),
            );
            cases += 1;
        }
    }
    assert_eq!(cases, EARCLIP_WRAPPERS.len() * EARCLIP_NODE_TYPES.len());
    assert_eq!(cases, 12);
}
#[test]
fn test_26_missing_module_level_wrapper_fails_explicitly() {
    let mut cases = 0;
    for wrapper in EARCLIP_WRAPPERS {
        let source = earclip_source(None);
        let start = source.find(&format!("def {wrapper}(")).unwrap();
        let end = source[start + 1..]
            .find("\ndef ")
            .map(|i| start + 1 + i + 1)
            .unwrap_or(source.len());
        let missing = format!("{}{}", &source[..start], &source[end..]);
        let err = earclip_check(&missing).unwrap_err();
        assert!(
            err.contains(&format!("missing FunctionDef {wrapper}")),
            "{err}"
        );
        cases += 1;
    }
    assert_eq!(cases, 4);
}
#[test]
fn test_26_invalid_python_is_parser_refusal_not_a_killed_mutant() {
    let err = earclip_check("def broken(:\n").unwrap_err();
    assert!(!err.is_empty());
    assert!(!err.contains("no retired earclip symbol"), "{err}");
    // A compiled but semantically rejected source is the mutant path, not this one.
    assert!(earclip_check(&earclip_source(Some((
        "ear_clip",
        "for x in x:\n        pass"
    ))))
    .is_ok());
}
#[test]
fn test_26_case_inventory_is_complete_and_pinned() {
    // Literal inventory; a truncated or edited table changes these counts instead of
    // silently dropping a negative control.
    assert_eq!(EARCLIP_RETIRED.len(), 5);
    assert_eq!(EARCLIP_WRAPPERS.len(), 4);
    assert_eq!(EARCLIP_NODE_TYPES.len(), 3);
    assert_eq!(
        EARCLIP_CHECKS,
        EARCLIP_RETIRED.len() + EARCLIP_WRAPPERS.len() * EARCLIP_NODE_TYPES.len()
    );
    // Every wrapper is a module-level FunctionDef in the positive control, so a dropped
    // wrapper surfaces as an explicit error, never as fewer checks.
    let v = earclip_outcome(&earclip_source(None));
    assert_eq!(v["ok"], true, "{:?}", v["failures"]);
    assert_eq!(v["passed"].as_u64(), Some(EARCLIP_CHECKS as u64));
    assert_eq!(v["failures"], json!([]));
}

/// Every `narwhal3d` module the startup preflight imports must exist, or the
/// app refuses to start when a retired Python module is still named there.
fn startup_imports(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find("from narwhal3d") {
        rest = &rest[at + "from narwhal3d".len()..];
        if let Some(dotted) = rest.strip_prefix('.') {
            let end = dotted
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(dotted.len());
            names.push(dotted[..end].to_owned());
            continue;
        }
        let Some(list) = rest.trim_start().strip_prefix("import") else {
            continue;
        };
        let list = list.trim_start();
        let body = match list.strip_prefix('(') {
            Some(inner) => &inner[..inner.find(')').unwrap_or(inner.len())],
            None => &list[..list.find('\n').unwrap_or(list.len())],
        };
        for item in body.split(',') {
            let name = item.split_whitespace().next().unwrap_or("");
            if !name.is_empty() {
                names.push(name.to_owned());
            }
        }
    }
    names
}

#[test]
fn startup_preflight_imports_only_existing_modules() {
    let source = fs::read_to_string(root().join("launch/check_native.py")).unwrap();
    let names = startup_imports(&source);
    assert!(names.iter().any(|n| n == "native_pure"), "{names:?}");
    let missing: Vec<_> = names
        .iter()
        .filter(|n| {
            !root().join(format!("narwhal3d/{n}.py")).is_file()
                && !root().join(format!("narwhal3d/{n}")).is_dir()
        })
        .collect();
    assert!(
        missing.is_empty(),
        "preflight imports retired modules: {missing:?}"
    );
    let broken = format!("{source}\n    from narwhal3d import divide as divide_mod\n");
    assert!(startup_imports(&broken).iter().any(|n| n == "divide"));
}

// #791: portable fixture/publication assertions retired from
// spike/test_native_only_policy.py's test_public_fixtures_are_data_not_reference_engines
// and test_numeric_json_data_has_reviewed_provenance.
const NUMERIC_DATA: &str = "spike/fixtures/numparse_golden.json";
const NUMERIC_ORIGIN: &str = "50267dd6d4504b14052d1ab7e54675f3c8750637";
const NUMERIC_SHA256: &str = "9016730b186ee2f394449b0eaa0c6761c7b5b101b66e89331f005ca0ab2203dd";
const NUMERIC_BYTES: usize = 329996;
const NUMERIC_ROWS: [(&str, u64); 2] = [("15.1.0", 2544), ("16.0.0", 2624)];
const HOST_DATA: &str = "native/ui_core/tests/data/host_ui31.json";

fn registered(c: &Value, key: &str, path: &str) -> bool {
    strings(&c[key]).iter().any(|p| p == path)
}

/// Replace UTF-16 surrogate escapes (which CPython's json.loads accepts and
/// serde_json refuses) with U+FFFD, copying every other byte and escape pair.
fn no_surrogates(blob: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(blob.len());
    let mut i = 0;
    while i < blob.len() {
        if blob[i] != b'\\' || i + 1 == blob.len() {
            out.push(blob[i]);
            i += 1;
            continue;
        }
        if blob[i + 1] == b'u' && i + 6 <= blob.len() {
            let hex = std::str::from_utf8(&blob[i + 2..i + 6]).unwrap_or("");
            if let Ok(unit) = u16::from_str_radix(hex, 16) {
                if (0xd800..=0xdfff).contains(&unit) {
                    out.extend_from_slice(b"\\ufffd");
                } else {
                    out.extend_from_slice(&blob[i..i + 6]);
                }
                i += 6;
                continue;
            }
        }
        out.extend_from_slice(&blob[i..i + 2]);
        i += 2;
    }
    out
}

/// A membership assertion with its own negative control: the same path removed from
/// a copy of the list must stop being registered, so an always-true check fails here.
fn assert_registered(c: &Value, key: &str, path: &str) {
    assert!(
        registered(c, key, path),
        "{path} is not registered in {key}"
    );
    let mut removed = c.clone();
    removed[key] = json!(strings(&c[key])
        .into_iter()
        .filter(|p| p != path)
        .collect::<Vec<_>>());
    assert!(
        !registered(&removed, key, path),
        "{path} negative control survived removal from {key}"
    );
}

#[test]
fn test_29_numeric_data_provenance_hash_and_schema_are_independently_pinned() {
    let r = root();
    let mut c = config();
    let blob = fs::read(r.join(NUMERIC_DATA)).unwrap();
    let provenance = c["FROZEN_JSON_FILES"][NUMERIC_DATA].clone();
    // Literal reviewed capture, not values re-blessed from the producer under test.
    assert_eq!(blob.len(), NUMERIC_BYTES);
    assert_eq!(sha(&blob), NUMERIC_SHA256);
    assert_eq!(provenance["origin"], NUMERIC_ORIGIN);
    assert_eq!(provenance["sha256"], NUMERIC_SHA256);
    // The full row-count table, in both directions, counted from the pinned bytes
    // with CPython's surrogate tolerance.
    let data: Value = serde_json::from_slice(&no_surrogates(&blob)).unwrap();
    let data = data.as_object().unwrap();
    assert_eq!(data.len(), NUMERIC_ROWS.len());
    for (version, rows) in NUMERIC_ROWS {
        assert_eq!(
            data[version].as_array().unwrap().len() as u64,
            rows,
            "{version}"
        );
        assert_eq!(provenance["rows"][version], rows, "{version}");
    }
    for version in provenance["rows"].as_object().unwrap().keys() {
        assert!(
            data.contains_key(version),
            "dropped fixture version {version}"
        );
    }
    // Published as non-executable test data and required in the publication set.
    assert_registered(&c, "TEST_FILES", NUMERIC_DATA);
    assert_registered(&c, "REQUIRED", NUMERIC_DATA);
    // The native scan agrees with the reviewed provenance.
    assert_eq!(
        serde_json::from_slice::<Value>(
            &frozen_scan("frozen_json_scan", NUMERIC_DATA, &blob, &c).unwrap()
        )
        .unwrap(),
        provenance
    );
    // Hash first: edited and truncated bytes are refused by provenance, not schema.
    for edited in [
        [blob.as_slice(), b" "].concat(),
        blob[..blob.len() / 2].to_vec(),
    ] {
        assert!(frozen_scan("frozen_json_scan", NUMERIC_DATA, &edited, &c)
            .unwrap_err()
            .contains("provenance hash"));
    }
    // Schema second: a malformed row table whose hash was deliberately recalibrated
    // passes provenance and must still be refused by row validation.
    let wrong = br#"{"15.1.0":"not rows","16.0.0":[]}"#;
    c["FROZEN_JSON_FILES"][NUMERIC_DATA]["sha256"] = sha(wrong).into();
    assert!(frozen_scan("frozen_json_scan", NUMERIC_DATA, wrong, &c)
        .unwrap_err()
        .contains("row count"));
}

#[test]
fn test_29_public_data_fixtures_are_registered_non_executable_json() {
    let r = root();
    let c = config();
    for path in [HOST_DATA] {
        let blob = fs::read(r.join(path)).unwrap();
        assert!(
            serde_json::from_slice::<Value>(&blob).unwrap().is_object(),
            "{path}"
        );
        // Captured data is JSON, never executable source hiding behind a data name.
        let executable = [blob.as_slice(), b"\ndef reference(): return 1\n"].concat();
        assert!(
            serde_json::from_slice::<Value>(&executable).is_err(),
            "{path}"
        );
        assert_registered(&c, "NATIVE_FILES", path);
        assert_registered(&c, "REQUIRED", path);
    }
    // A retired executable oracle cannot reappear as a public test.
    for path in ["spike/fixtures/textfield_168212d4.py"] {
        assert!(!registered(&c, "TEST_FILES", path), "{path}");
        assert!(!registered(&c, "REQUIRED", path), "{path}");
    }
    // The native numeric parser and its host test stay published.
    for path in [
        "native/pure_core/src/numparse_owned.rs",
        "spike/test_numparse_owned.py",
    ] {
        assert!(
            registered(&c, "NATIVE_FILES", path) || registered(&c, "TEST_FILES", path),
            "{path}"
        );
        assert_registered(&c, "REQUIRED", path);
    }
    assert_registered(&c, "ROOT_FILES", "docs/reviews/2026-10-31-native-only.md");
}

// #792: owner-syntax and data-literal assertions retired from
// spike/test_native_only_policy.py. `syntactic_provenance` and
// `provenance_is_not_whole_file_exemption` already hold the transcript rows; these add the
// rest. "subject" stands for the policy word, so this file passes the same audit.
#[test]
fn test_30_registry_owner_fields_are_accepted_only_in_their_files() {
    let source = "fn check(subject: u64) {}\nfn close(subject: &Value) {}\n\
                  let r = Request { subject: owner_id };\n";
    let blob = source.replace("subject", "owner").into_bytes();
    // Only the three field names are renamed; `owner_id` stays.
    let normalized = source.replace("subject", "value").into_bytes();
    for path in [
        "native/application_core/src/live_objects.rs",
        "native/application_core/src/object_registry.rs",
        "native/application_core/src/object_registry_tests.rs",
        "native/application_core/tests/object_registry_protocol.rs",
    ] {
        assert_eq!(audit(path, &blob), Vec::<String>::new(), "{path}");
        let scanned = code_provenance_scan(&root(), path, &blob);
        assert_eq!(scanned, normalized, "{path}");
    }
    assert!(!audit("unapproved.rs", &blob).is_empty());
}

#[test]
fn test_30_owner_comments_strings_and_other_syntax_stay_private() {
    let rows: [(&str, &str, &[&str]); 4] = [
        (
            "narwhal3d/native_transcript.py",
            "Owner",
            &[
                "# class subject:\n",
                "text = \"class subject:\"\n",
                "class subject:\n    \"\"\"subject: private attribution\"\"\"\n",
                "class subject:  # subject: private attribution\n    pass\n",
                "subject: Base\n",
            ],
        ),
        (
            "spike/test_ui_transcript_model.py",
            "owner",
            &[
                "# with manager() as subject:\n",
                "text = \"as subject:\"\n",
                "with manager() as subject:  # subject: private attribution\n    pass\n",
                "def unrelated(subject: int):\n    pass\n",
            ],
        ),
        (
            "native/application_core/src/object_registry.rs",
            "owner",
            &[
                "// subject: u64\n",
                "/* subject: u64 */",
                "const NOTE: &str = \"subject: private\";",
                "const NOTE: &str = r#\"subject: private\"#;",
                "fn check(subject: u64) {} // subject: private\n",
                "struct Other { subject: Person }",
            ],
        ),
        (
            "native/ui_core/src/transcript_ffi.rs",
            "owner",
            &["const X: &[u8] = br#\"fn reply(handle: u64, subject: &Transcript) -> Reply { }\"#;"],
        ),
    ];
    for (path, word, sources) in rows {
        for source in sources {
            let problems = audit(path, source.replace("subject", word).as_bytes());
            assert!(
                problems.iter().any(|p| p.contains("private/legacy marker")),
                "{path}: {source:?} gave {problems:?}"
            );
        }
    }
}

#[test]
fn test_30_a_data_literal_does_not_exempt_its_file() {
    let (path, c) = ("spike/ui_golden_data.py", config());
    let safe = b"import json\nDATA = json.loads(\"[]\")\n";
    assert_eq!(audit(path, safe), Vec::<String>::new());
    let marked = [safe.as_slice(), ["\n# g", "-9\n"].concat().as_bytes()].concat();
    let scanned = frozen_scan("frozen_data_scan", path, &marked, &c).unwrap();
    assert_eq!(scanned, marked);
    assert!(!audit(path, &marked).is_empty());
    for retired in [
        "spike/test_ui_core_golden.py",
        "spike/test_rust_history_trace.py",
    ] {
        assert!(retirement_path_problem(retired).is_some(), "{retired}");
        assert!(!root().join(retired).exists(), "{retired}");
        assert!(!registered(&c, "TEST_FILES", retired), "{retired}");
    }
}
