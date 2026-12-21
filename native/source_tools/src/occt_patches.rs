//! OCCT patch series: verification and application.
//!
//! `native/geometry_core/occt_patches/mitcad-occt-8.0.1.series` holds patches to the
//! official OCCT V8_0_1 source, in application order, from MitCad
//! (github.com/mitcad/Mitcad, `third_party/vcpkg-ports/opencascade`). Each patch is
//! under OCCT's own licence (LGPL-2.1-only WITH OCCT-exception-1.0), which its header
//! states; see that directory's README.md.
//!
//! The series is one file of sections, each opened by
//! `#### PATCH <name> <sha256 of the section body>`. The checks here refuse a
//! series whose bytes differ from the pinned hash, a section whose body differs
//! from its own hash, a section without the OCCT licence header, and (with a source
//! tree) any patch that no longer applies in order. That last check is meant to run
//! on every OCCT bump: a patch that stops applying is named and the run fails.

use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
};

/// Repository-relative path of the series file.
pub const SERIES_PATH: &str = "native/geometry_core/occt_patches/mitcad-occt-8.0.1.series";
/// SHA-256 of the whole series file; change it only together with the series.
pub const SERIES_SHA256: &str = "3f3325cac08d431a69eaeb4698643b1f0e01a9804c1075b4ca8d5e76244e1725";
const HEADER: &str = "#### PATCH ";
const LICENCE_LINE: &str = "SPDX-License-Identifier: LGPL-2.1-only WITH OCCT-exception-1.0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub name: String,
    pub body: String,
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Splits a series into its patches, checking each section's own hash, the
/// licence header and that names are unique.
pub fn parse_series(text: &str) -> Result<Vec<Patch>, String> {
    let mut patches = Vec::new();
    let mut names = BTreeSet::new();
    let mut current: Option<(String, String, String)> = None;
    let mut finish = |item: Option<(String, String, String)>| -> Result<(), String> {
        if let Some((name, hash, body)) = item {
            let actual = sha256_hex(body.as_bytes());
            if actual != hash {
                return Err(format!(
                    "OCCT patch {name}: body hash {actual} != recorded {hash}"
                ));
            }
            if !body.lines().take(4).any(|l| l.trim() == LICENCE_LINE) {
                return Err(format!("OCCT patch {name}: no `{LICENCE_LINE}` header"));
            }
            if !body.contains("\n--- a/") && !body.contains("\n--- /dev/null") {
                return Err(format!("OCCT patch {name}: contains no diff"));
            }
            patches.push(Patch { name, body });
        }
        Ok(())
    };
    for line in text.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix(HEADER) {
            finish(current.take())?;
            let mut fields = rest.split_whitespace();
            let (Some(name), Some(hash), None) = (fields.next(), fields.next(), fields.next())
            else {
                return Err(format!("malformed series header: {}", line.trim_end()));
            };
            if !name.ends_with(".patch") || name.contains('/') {
                return Err(format!("bad OCCT patch name {name}"));
            }
            if !names.insert(name.to_owned()) {
                return Err(format!("OCCT patch {name} appears twice"));
            }
            current = Some((name.to_owned(), hash.to_owned(), String::new()));
        } else if let Some((_, _, body)) = current.as_mut() {
            body.push_str(line);
        } else if !line.trim().is_empty() && !line.starts_with('#') {
            return Err("series text before the first patch header".into());
        }
    }
    finish(current.take())?;
    if patches.is_empty() {
        return Err("OCCT patch series is empty".into());
    }
    Ok(patches)
}

/// Builds a series file from patches (used to create and to test it).
pub fn render_series(patches: &[Patch]) -> String {
    let mut out = String::from(
        "# OCCT patch series; see README.md. Generated: edit with occt-patches tooling.\n",
    );
    for p in patches {
        out.push_str(&format!(
            "{HEADER}{} {}\n",
            p.name,
            sha256_hex(p.body.as_bytes())
        ));
        out.push_str(&p.body);
    }
    out
}

/// Reads and verifies the repository's series against its pinned hash.
pub fn load_pinned(root: &Path) -> Result<Vec<Patch>, String> {
    let path = root.join(SERIES_PATH);
    let bytes = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let actual = sha256_hex(&bytes);
    if actual != SERIES_SHA256 {
        return Err(format!(
            "{SERIES_PATH}: sha256 {actual} != pinned {SERIES_SHA256}"
        ));
    }
    parse_series(std::str::from_utf8(&bytes).map_err(|e| format!("{SERIES_PATH}: {e}"))?)
}

fn safe_relative(path: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(path);
    if p.components().all(|c| matches!(c, Component::Normal(_))) {
        Ok(p)
    } else {
        Err(format!("unsafe path in OCCT patch: {path}"))
    }
}

/// Paths a patch touches: both sides of every `--- a/` / `+++ b/` file header
/// (some patches are git diffs, some plain unified diffs; both have these).
fn touched(patch: &Patch) -> Result<BTreeSet<PathBuf>, String> {
    let mut out = BTreeSet::new();
    let lines: Vec<&str> = patch.body.lines().collect();
    // a file header is a "--- " line directly followed by a "+++ " line
    for pair in lines.windows(2) {
        let (Some(old), Some(new)) = (pair[0].strip_prefix("--- "), pair[1].strip_prefix("+++ "))
        else {
            continue;
        };
        for (side, prefix) in [(old, "a/"), (new, "b/")] {
            let path = side.split('\t').next().unwrap_or(side).trim_end();
            if path == "/dev/null" {
                continue;
            }
            let rel = path
                .strip_prefix(prefix)
                .ok_or_else(|| format!("OCCT patch {}: bad file header {path}", patch.name))?;
            out.insert(safe_relative(rel)?);
        }
    }
    if out.is_empty() {
        return Err(format!("OCCT patch {}: touches no file", patch.name));
    }
    Ok(out)
}

fn git_apply(dir: &Path, patch_file: &Path, check: bool) -> Result<(), String> {
    let mut cmd = Command::new("git");
    cmd.arg("apply");
    if check {
        cmd.arg("--check");
    }
    let out = cmd
        .arg("--whitespace=nowarn")
        .arg(patch_file)
        .current_dir(dir)
        // never let a surrounding repository or config change the result
        .env("GIT_CEILING_DIRECTORIES", dir.parent().unwrap_or(dir))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .map_err(|e| format!("cannot run git apply: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr)
            .lines()
            .take(4)
            .collect::<Vec<_>>()
            .join("; "))
    }
}

/// Applies `patches` in order to the tree at `dir`, in place. Fails naming the
/// first patch that does not apply; patches before it stay applied.
pub fn apply_in_place(dir: &Path, patches: &[Patch], scratch: &Path) -> Result<usize, String> {
    fs::create_dir_all(scratch).map_err(|e| e.to_string())?;
    for (index, patch) in patches.iter().enumerate() {
        let file = scratch.join(format!("{index:04}.patch"));
        fs::write(&file, &patch.body).map_err(|e| e.to_string())?;
        git_apply(dir, &file, true)
            .and_then(|()| git_apply(dir, &file, false))
            .map_err(|e| {
                format!(
                    "OCCT patch {} ({} of {}) does not apply: {e}",
                    patch.name,
                    index + 1,
                    patches.len()
                )
            })?;
        let _ = fs::remove_file(&file);
    }
    Ok(patches.len())
}

/// Checks that the series applies in order to `source` without touching it: only
/// the files the series touches are copied into `scratch` and patched there.
pub fn check_applies(source: &Path, patches: &[Patch], scratch: &Path) -> Result<usize, String> {
    if scratch.exists() {
        fs::remove_dir_all(scratch)
            .map_err(|e| format!("cannot clear {}: {e}", scratch.display()))?;
    }
    let tree = scratch.join("tree");
    fs::create_dir_all(&tree).map_err(|e| e.to_string())?;
    let mut all = BTreeSet::new();
    for p in patches {
        all.extend(touched(p)?);
    }
    for rel in &all {
        let from = source.join(rel);
        if from.is_file() {
            let to = tree.join(rel);
            fs::create_dir_all(to.parent().unwrap_or(&tree)).map_err(|e| e.to_string())?;
            fs::copy(&from, &to).map_err(|e| format!("cannot copy {}: {e}", from.display()))?;
        }
    }
    let result = apply_in_place(&tree, patches, &scratch.join("patches"));
    let _ = fs::remove_dir_all(scratch);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(name: &str, diff: &str) -> Patch {
        Patch {
            name: name.into(),
            body: format!(
                "Test patch, under OCCT's licence:\n{LICENCE_LINE}\n\nDescription.\n{diff}"
            ),
        }
    }

    const FIRST: &str = "diff --git a/src/a.txt b/src/a.txt\n--- a/src/a.txt\n+++ b/src/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n";
    const SECOND: &str = "diff --git a/src/a.txt b/src/a.txt\n--- a/src/a.txt\n+++ b/src/a.txt\n@@ -1,3 +1,3 @@\n one\n-TWO\n+2\n three\n";

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nw-occt-patches-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn source(tag: &str, content: &str) -> PathBuf {
        let dir = scratch(&format!("{tag}-src"));
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/a.txt"), content).unwrap();
        dir
    }

    #[test]
    fn series_round_trips_and_applies_in_order() {
        let series = vec![patch("0001-a.patch", FIRST), patch("0002-b.patch", SECOND)];
        let parsed = parse_series(&render_series(&series)).unwrap();
        assert_eq!(parsed, series);
        let src = source("ok", "one\ntwo\nthree\n");
        assert_eq!(
            check_applies(&src, &parsed, &scratch("ok-work")).unwrap(),
            2
        );
        // the source itself is untouched by the check
        assert_eq!(
            fs::read_to_string(src.join("src/a.txt")).unwrap(),
            "one\ntwo\nthree\n"
        );
        apply_in_place(&src, &parsed, &scratch("ok-inplace")).unwrap();
        assert_eq!(
            fs::read_to_string(src.join("src/a.txt")).unwrap(),
            "one\n2\nthree\n"
        );
        let _ = fs::remove_dir_all(src);
    }

    #[test]
    fn a_patch_that_no_longer_applies_is_named() {
        // as after an OCCT bump that changed the patched line
        let series = vec![patch("0001-a.patch", FIRST), patch("0002-b.patch", SECOND)];
        let src = source("bump", "one\nzwei\nthree\n");
        let err = check_applies(&src, &series, &scratch("bump-work")).unwrap_err();
        assert!(
            err.contains("0001-a.patch (1 of 2) does not apply"),
            "{err}"
        );
        // out of order: the second patch's context exists only after the first
        let reordered = vec![series[1].clone(), series[0].clone()];
        let src2 = source("order", "one\ntwo\nthree\n");
        let err = check_applies(&src2, &reordered, &scratch("order-work")).unwrap_err();
        assert!(err.contains("0002-b.patch (1 of 2)"), "{err}");
        let _ = fs::remove_dir_all(src);
        let _ = fs::remove_dir_all(src2);
    }

    #[test]
    fn corrupt_unlicensed_or_duplicate_sections_are_refused() {
        let good = render_series(&[patch("0001-a.patch", FIRST)]);
        assert!(parse_series(&good.replace("+TWO", "+T0O"))
            .unwrap_err()
            .contains("body hash"));
        let unlicensed = render_series(&[Patch {
            name: "0001-a.patch".into(),
            body: format!("No header.\n{FIRST}"),
        }]);
        assert!(parse_series(&unlicensed).unwrap_err().contains("SPDX"));
        let twice = render_series(&[patch("0001-a.patch", FIRST), patch("0001-a.patch", SECOND)]);
        assert!(parse_series(&twice).unwrap_err().contains("twice"));
        let escaping = Patch {
            name: "0001-a.patch".into(),
            body: patch("x", &FIRST.replace("--- a/src/a.txt", "--- a/../a.txt")).body,
        };
        assert!(touched(&escaping).unwrap_err().contains("unsafe path"));
    }

    #[test]
    fn the_repository_series_matches_its_pin() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let patches = load_pinned(&root).unwrap();
        // every MitCad patch but the five packaging ones (README.md), including the
        // six once left out over a move-source orientation bug of ours, now fixed
        assert_eq!(patches.len(), 584);
        for id in ["1521-", "2582-", "4821-", "4863-", "5276-", "5380-"] {
            assert!(patches.iter().any(|p| p.name.starts_with(id)), "{id}");
        }
        for p in &patches {
            let first = p.body.lines().next().unwrap_or("").to_ascii_lowercase();
            assert_eq!(
                first, "mitcad's patch to occt 8.0.1, under occt's licence:",
                "{}",
                p.name
            );
        }
    }
}
