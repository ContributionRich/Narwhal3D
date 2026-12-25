use narwhal_source_tools::blender_inventory::{check, scan, scan_text, Baseline};
use std::{fs, process::Command, time::Instant};
#[test]
fn symbols_aliases_kinds_and_unassigned_are_visible() {
    let rows = scan_text("test.py", "import bpy as host\nhost.data.objects\nbpy.types.SpaceView3D.draw_handler_add\nWM_event_add\nimport bmesh\nbpy.app.handlers.register\n");
    for (symbol, kind) in [
        ("bpy.data.objects", "document"),
        ("bpy.types.SpaceView3D.draw_handler_add", "draw"),
        ("WM_event_add", "event"),
        ("bmesh", "document"),
        ("bpy.app.handlers.register", "startup"),
    ] {
        assert!(
            rows.iter()
                .any(|r| r.site.symbol == symbol && r.kind == kind && r.issue.is_none()),
            "{symbol}"
        );
    }
    assert_eq!(
        scan_text("blender_patches/cad_boundary_wires.patch", "bpy.types.X")[0].issue,
        Some(1253)
    );
    assert_eq!(
        scan_text("test.py", "from bpy import types")[0].site.symbol,
        "bpy"
    );
}
#[test]
fn new_site_fails_even_when_an_old_site_is_removed() {
    let rows = scan_text("old.py", "import bpy\n");
    let baseline = Baseline {
        version: 1,
        count: rows.len(),
        sites: rows.iter().map(|r| r.site.clone()).collect(),
    };
    check(&rows, &baseline).unwrap();
    check(&[], &baseline).unwrap();
    let error = check(&scan_text("new.py", "import bpy\n"), &baseline).unwrap_err();
    assert!(error.contains("new.py:1 bpy"), "{error}");
    let mut invalid = baseline.clone();
    invalid.count += 1;
    assert!(check(&rows, &invalid).is_err());
}
#[test]
fn tracked_fixture_import_is_detected_and_untracked_files_are_not_scanned() {
    let root = std::env::temp_dir().join(format!("nw-blender-inventory-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .status()
            .unwrap()
            .success())
    };
    git(&["init", "-q"]);
    fs::write(root.join("fixture.py"), "# initially empty\n").unwrap();
    git(&["add", "fixture.py"]);
    let baseline = Baseline {
        version: 1,
        count: 0,
        sites: vec![],
    };
    fs::write(root.join("untracked.py"), "import bpy\n").unwrap();
    check(&scan(&root).unwrap(), &baseline).unwrap();
    fs::write(root.join("fixture.py"), "import bpy\n").unwrap();
    let error = check(&scan(&root).unwrap(), &baseline).unwrap_err();
    assert!(error.contains("fixture.py:1 bpy"));
    fs::write(root.join("fixture.py"), [0xff]).unwrap();
    assert!(scan(&root).unwrap_err().contains("not UTF-8"));
    fs::remove_file(root.join("fixture.py")).unwrap();
    check(&scan(&root).unwrap(), &baseline).unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn full_tracked_tree_is_under_five_seconds() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let start = Instant::now();
    let rows = scan(&root).unwrap();
    assert!(!rows.is_empty());
    assert!(
        start.elapsed().as_secs_f64() < 5.0,
        "scan took {:?}",
        start.elapsed()
    );
}
#[test]
fn actual_cli_table_and_checked_baseline() {
    let output = Command::new(env!("CARGO_BIN_EXE_narwhal-source-tools"))
        .args(["blender-inventory", "check"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let table = String::from_utf8(output.stdout).unwrap();
    assert!(table.starts_with("file:line\tsymbol\tkind\treplacement issue\n"));
    assert!(table.contains("\tunassigned\n"));
    // #1253 sites are retired, and the #1256 document-mirror rows went with the
    // Blender host's Python (c-blender-out).
    assert!(!table.contains("\t#1256\n"));
    assert!(!table.contains("\t#1253\n"));
    for kind in ["UI", "draw", "event", "document", "startup"] {
        assert!(table.contains(&format!("\t{kind}\t")));
    }
    assert!(table.lines().last().unwrap().starts_with("TOTAL\t"));
}
#[test]
fn workflow_runs_contracts_and_compares_pr_base() {
    let workflow = fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.github/workflows/blender-inventory.yml"),
    )
    .unwrap();
    assert!(workflow.contains("--test blender_inventory"));
    assert!(workflow.contains("blender-inventory check --base"));
    assert!(workflow.contains("fetch-depth: 0"));
}
#[test]
fn retirements_must_lower_the_committed_budget() {
    use narwhal_source_tools::blender_inventory::check_snapshot;
    let rows = scan_text("old.py", "import bpy\n");
    let baseline = Baseline {
        version: 1,
        count: rows.len(),
        sites: rows.iter().map(|r| r.site.clone()).collect(),
    };
    assert!(check_snapshot(&[], &baseline)
        .unwrap_err()
        .contains("refresh"));
    check_snapshot(&rows, &baseline).unwrap();
}
#[test]
fn refreshed_baseline_cannot_launder_new_sites_against_pr_base() {
    use narwhal_source_tools::blender_inventory::check_base;
    let root = std::env::temp_dir().join(format!("nw-blender-base-{}", std::process::id()));
    let directory = root.join("native/source_tools/fixtures");
    fs::create_dir_all(&directory).unwrap();
    assert!(Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    let rows = scan_text("old.py", "import bpy\n");
    let old = Baseline {
        version: 1,
        count: rows.len(),
        sites: rows.iter().map(|r| r.site.clone()).collect(),
    };
    fs::write(
        directory.join("blender_inventory.json"),
        serde_json::to_vec(&old).unwrap(),
    )
    .unwrap();
    assert!(Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["add", "native"])
        .status()
        .unwrap()
        .success());
    let tree = Command::new("git")
        .arg("-C")
        .arg(&root)
        .arg("write-tree")
        .output()
        .unwrap();
    assert!(tree.status.success());
    let revision = String::from_utf8(tree.stdout).unwrap();
    check_base(&root, &rows, &old, revision.trim()).unwrap();
    let mut changed = rows;
    changed.extend(scan_text("new.py", "import bpy\n"));
    let raised = Baseline {
        version: 1,
        count: changed.len(),
        sites: changed.iter().map(|r| r.site.clone()).collect(),
    };
    assert!(check_base(&root, &changed, &raised, revision.trim())
        .unwrap_err()
        .contains("new.py:1 bpy"));
    assert!(check_base(&root, &changed, &raised, "invalid-reference").is_err());
    fs::remove_dir_all(root).unwrap();
}
