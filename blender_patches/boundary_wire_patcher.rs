//! Apply Narwhal 3D's CAD boundary-wire patch to Blender 5.2.2 source.
//!
//! CAD solids are triangulated only for viewport shading. Their meaningful
//! lines are the split Brep boundaries; manifold triangle edges must never
//! leak into Shaded or Wireframe. The patch adds
//! `Mesh.narwhal_boundary_wires` and makes the wire extractor hide every
//! manifold edge on flagged meshes, while stock meshes keep the
//! `edge_factor_calc` branch. Actual mesh-command objects remain stock.
//!
//! Compile with `rustc --edition 2024`; no external crates required.
//! Usage: `boundary_wire_patcher [--source SOURCE | SOURCE/source/blender] [--check]`.
//! Without a source argument the tree defaults to
//! `tools/blender-src/source/blender`, matching the retired Python
//! patcher's project-root default. Every anchor in every touched file is
//! validated before any file is written, so drift fails closed by name
//! instead of publishing a half-patched tree. Idempotent: a second run
//! reports `already patched` and leaves identical bytes.
use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// Exact edits carried over byte-for-byte from the retired Python patcher:
/// the `1 << 6` flag with its `ME_FLAG_UNUSED_6` compatibility alias, the
/// RNA property, the extractor flag, and the `boundary_wires_only ? 1.0f`
/// branch over the stock `edge_factor_calc` branch.
const EDITS: &[(&str, &str, &str)] = &[
    (
        "makesdna/DNA_mesh_types.h",
        r##"  ME_FLAG_UNUSED_6 = 1 << 6,     /* cleared */
"##,
        r##"  /** CAD viewport mesh: draw split Brep boundaries, not the manifold
   * triangulation used only to shade surfaces. */
  ME_NARWHAL_BOUNDARY_WIRES = 1 << 6,
  ME_FLAG_UNUSED_6 = ME_NARWHAL_BOUNDARY_WIRES, /* versioning compatibility */
"##,
    ),
    (
        "makesrna/intern/rna_mesh.cc",
        r##"  RNA_define_verify_sdna(false);
  prop = RNA_def_property(srna, "has_custom_normals", PROP_BOOLEAN, PROP_NONE);
"##,
        r##"  /* Narwhal 3D analytic CAD objects use a render mesh for fill only. */
  prop = RNA_def_property(srna, "narwhal_boundary_wires", PROP_BOOLEAN, PROP_NONE);
  RNA_def_property_boolean_sdna(prop, nullptr, "flag", ME_NARWHAL_BOUNDARY_WIRES);
  RNA_def_property_clear_flag(prop, PROP_ANIMATABLE);
  RNA_def_property_ui_text(
      prop,
      "Boundary Wires Only (Narwhal 3D)",
      "Draw split CAD boundaries but hide manifold viewport triangulation");
  RNA_def_property_update(prop, 0, "rna_Mesh_update_draw");

  RNA_define_verify_sdna(false);
  prop = RNA_def_property(srna, "has_custom_normals", PROP_BOOLEAN, PROP_NONE);
"##,
    ),
    (
        "draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc",
        r##"  const BitSpan optimal_display_edges = mr.mesh->runtime->subsurf_optimal_display_edges;

  Array<int8_t> edge_face_count(mr.edges_num, 0);
"##,
        r##"  const BitSpan optimal_display_edges = mr.mesh->runtime->subsurf_optimal_display_edges;
  /* The mesh shades analytic CAD surfaces. Only non-manifold or split Brep
   * boundaries are meaningful wires; manifold edges are internal tessellation. */
  const bool boundary_wires_only =
      (mr.mesh->flag & ME_NARWHAL_BOUNDARY_WIRES) != 0;

  Array<int8_t> edge_face_count(mr.edges_num, 0);
"##,
    ),
    (
        "draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc",
        r##"          const float factor = edge_factor_calc(face_normals[other_face], face_normals[face]);
          vbo_data[medata->corner_a] = factor;
"##,
        r##"          const float factor = boundary_wires_only ?
                                   1.0f :
                                   edge_factor_calc(face_normals[other_face],
                                                    face_normals[face]);
          vbo_data[medata->corner_a] = factor;
"##,
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditState {
    Patched,
    AlreadyPatched,
}

struct FilePlan {
    rel: &'static str,
    path: PathBuf,
    original: String,
    planned: String,
    states: Vec<(EditState, &'static str)>,
}

fn ensure_safe_source_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let root_meta =
        fs::symlink_metadata(root).map_err(|e| format!("PATCH FAILED: {}: {e}", root.display()))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(format!(
            "PATCH FAILED: source root is not a real directory: {}",
            root.display()
        ));
    }
    // Resolve relative roots against the current working directory lexically (without
    // following symlinks) so every ancestor from the filesystem root down to `root` is
    // checked without ever calling `symlink_metadata("")` on an empty parent path.
    let abs_root = if root.is_absolute() {
        root.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|e| format!("PATCH FAILED: {rel}: current_dir: {e}"))?
            .join(root)
    };
    let mut ancestry_path = PathBuf::new();
    for component in abs_root.components() {
        if matches!(component, std::path::Component::CurDir) {
            continue;
        }
        ancestry_path.push(component);
        let meta = fs::symlink_metadata(&ancestry_path).map_err(|e| {
            format!(
                "PATCH FAILED: root ancestry {}: {e}",
                ancestry_path.display()
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "PATCH FAILED: {rel}: symlinked root ancestor: {}",
                ancestry_path.display()
            ));
        }
        if !meta.is_dir() {
            return Err(format!(
                "PATCH FAILED: {rel}: root ancestor is not a directory: {}",
                ancestry_path.display()
            ));
        }
    }
    let mut cur = root.to_path_buf();
    let rel_path = Path::new(rel);
    let components: Vec<_> = rel_path.components().collect();
    for comp in &components[..components.len().saturating_sub(1)] {
        cur.push(comp);
        let meta = fs::symlink_metadata(&cur)
            .map_err(|e| format!("PATCH FAILED: {rel}: ancestor {}: {e}", cur.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "PATCH FAILED: {rel}: symlinked ancestor: {}",
                cur.display()
            ));
        }
        if !meta.is_dir() {
            return Err(format!(
                "PATCH FAILED: {rel}: ancestor is not a directory: {}",
                cur.display()
            ));
        }
    }
    Ok(root.join(rel_path))
}

fn plan(root: &Path) -> Result<Vec<FilePlan>, String> {
    let mut files: Vec<FilePlan> = Vec::new();
    for &(rel, old, new) in EDITS {
        let index = match files.iter().position(|f| f.rel == rel) {
            Some(index) => index,
            None => {
                let path = ensure_safe_source_path(root, rel)?;
                let meta =
                    fs::symlink_metadata(&path).map_err(|e| format!("PATCH FAILED: {rel}: {e}"))?;
                if !meta.is_file() || meta.file_type().is_symlink() {
                    return Err(format!(
                        "PATCH FAILED: {rel}: not a regular source file: {}",
                        path.display()
                    ));
                }
                let original =
                    fs::read_to_string(&path).map_err(|e| format!("PATCH FAILED: {rel}: {e}"))?;
                files.push(FilePlan {
                    rel,
                    path,
                    planned: original.clone(),
                    original,
                    states: Vec::new(),
                });
                files.len() - 1
            }
        };
        let text = &mut files[index].planned;
        let state = if text.matches(new).count() == 1 {
            // The installed block is accepted only when no stock anchor
            // survives outside it; a restacked or partial install refuses
            // instead of growing a second copy.
            if text.replacen(new, "", 1).contains(old) {
                return Err(format!("PATCH FAILED: {rel}: duplicate anchor"));
            }
            EditState::AlreadyPatched
        } else if text.matches(new).count() > 1 {
            return Err(format!(
                "PATCH FAILED: {rel}: patched anchor found {} times",
                text.matches(new).count()
            ));
        } else if text.matches(old).count() != 1 {
            return Err(format!(
                "PATCH FAILED: {rel}: anchor found {} times",
                text.matches(old).count()
            ));
        } else {
            *text = text.replacen(old, new, 1);
            EditState::Patched
        };
        files[index].states.push((state, rel));
    }
    Ok(files)
}

fn apply(root: &Path, check: bool) -> Result<Vec<String>, String> {
    // Validate every anchor in every file before changing any file.
    let files = plan(root)?;
    if check {
        for file in &files {
            if file
                .states
                .iter()
                .any(|(state, _)| *state == EditState::Patched)
            {
                return Err(format!("boundary wires patch not applied: {}", file.rel));
            }
        }
    } else {
        for file in &files {
            if file.planned != file.original {
                // Re-validate destination path immediately before writing so a
                // post-plan symlink swap cannot redirect a patch write.
                let safe = ensure_safe_source_path(root, file.rel)?;
                if safe != file.path {
                    return Err(format!(
                        "PATCH FAILED: {}: path changed during apply",
                        file.rel
                    ));
                }
                let meta = fs::symlink_metadata(&safe)
                    .map_err(|e| format!("PATCH FAILED: {}: {e}", file.rel))?;
                if !meta.is_file() || meta.file_type().is_symlink() {
                    return Err(format!(
                        "PATCH FAILED: {}: not a regular source file: {}",
                        file.rel,
                        safe.display()
                    ));
                }
                fs::write(&safe, &file.planned)
                    .map_err(|e| format!("PATCH FAILED: {}: {e}", file.rel))?;
            }
        }
    }
    let mut lines = Vec::new();
    for file in &files {
        for (state, rel) in &file.states {
            lines.push(match state {
                EditState::Patched => format!("patched: {rel}"),
                EditState::AlreadyPatched => format!("already patched: {rel}"),
            });
        }
    }
    Ok(lines)
}

fn parse_args<I>(args: I) -> Result<(PathBuf, bool), String>
where
    I: IntoIterator<Item = String>,
{
    let mut root: Option<PathBuf> = None;
    let mut check = false;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if arg == "--check" && !check {
            check = true;
        } else if arg == "--source" {
            if root.is_some() {
                return Err(
                    "usage: boundary_wire_patcher [--source SOURCE | SOURCE/source/blender] [--check]"
                        .into(),
                );
            }
            let Some(value) = it.next() else {
                return Err(
                    "usage: boundary_wire_patcher [--source SOURCE | SOURCE/source/blender] [--check]"
                        .into(),
                );
            };
            root = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--source=") {
            if root.is_some() || value.is_empty() {
                return Err(
                    "usage: boundary_wire_patcher [--source SOURCE | SOURCE/source/blender] [--check]"
                        .into(),
                );
            }
            root = Some(PathBuf::from(value));
        } else if root.is_none() && !arg.starts_with('-') {
            root = Some(PathBuf::from(arg));
        } else {
            return Err(
                "usage: boundary_wire_patcher [--source SOURCE | SOURCE/source/blender] [--check]"
                    .into(),
            );
        }
    }
    Ok((
        root.unwrap_or_else(|| PathBuf::from("tools/blender-src/source/blender")),
        check,
    ))
}

fn main() {
    match parse_args(env::args().skip(1)) {
        Ok((root, check)) => match apply(&root, check) {
            Ok(lines) => {
                for line in lines {
                    println!("{line}");
                }
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        },
        Err(usage) => {
            eprintln!("{usage}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    const DNA_ORIGINAL: &str = r##"header
  ME_FLAG_UNUSED_6 = 1 << 6,     /* cleared */
  ME_FLAG_UNUSED_7 = 1 << 7,
footer
"##;
    const DNA_PATCHED: &str = r##"header
  /** CAD viewport mesh: draw split Brep boundaries, not the manifold
   * triangulation used only to shade surfaces. */
  ME_NARWHAL_BOUNDARY_WIRES = 1 << 6,
  ME_FLAG_UNUSED_6 = ME_NARWHAL_BOUNDARY_WIRES, /* versioning compatibility */
  ME_FLAG_UNUSED_7 = 1 << 7,
footer
"##;
    const RNA_ORIGINAL: &str = r##"before
  RNA_define_verify_sdna(false);
  prop = RNA_def_property(srna, "has_custom_normals", PROP_BOOLEAN, PROP_NONE);
after
"##;
    const RNA_PATCHED: &str = r##"before
  /* Narwhal 3D analytic CAD objects use a render mesh for fill only. */
  prop = RNA_def_property(srna, "narwhal_boundary_wires", PROP_BOOLEAN, PROP_NONE);
  RNA_def_property_boolean_sdna(prop, nullptr, "flag", ME_NARWHAL_BOUNDARY_WIRES);
  RNA_def_property_clear_flag(prop, PROP_ANIMATABLE);
  RNA_def_property_ui_text(
      prop,
      "Boundary Wires Only (Narwhal 3D)",
      "Draw split CAD boundaries but hide manifold viewport triangulation");
  RNA_def_property_update(prop, 0, "rna_Mesh_update_draw");

  RNA_define_verify_sdna(false);
  prop = RNA_def_property(srna, "has_custom_normals", PROP_BOOLEAN, PROP_NONE);
after
"##;
    const EXTRACTOR_ORIGINAL: &str = r##"top
  const BitSpan optimal_display_edges = mr.mesh->runtime->subsurf_optimal_display_edges;

  Array<int8_t> edge_face_count(mr.edges_num, 0);
mid
          const float factor = edge_factor_calc(face_normals[other_face], face_normals[face]);
          vbo_data[medata->corner_a] = factor;
bottom
"##;
    const EXTRACTOR_PATCHED: &str = r##"top
  const BitSpan optimal_display_edges = mr.mesh->runtime->subsurf_optimal_display_edges;
  /* The mesh shades analytic CAD surfaces. Only non-manifold or split Brep
   * boundaries are meaningful wires; manifold edges are internal tessellation. */
  const bool boundary_wires_only =
      (mr.mesh->flag & ME_NARWHAL_BOUNDARY_WIRES) != 0;

  Array<int8_t> edge_face_count(mr.edges_num, 0);
mid
          const float factor = boundary_wires_only ?
                                   1.0f :
                                   edge_factor_calc(face_normals[other_face],
                                                    face_normals[face]);
          vbo_data[medata->corner_a] = factor;
bottom
"##;

    /// Complete extractor payload a producer mutation must fail against:
    /// flagged meshes take `1.0f`; stock meshes keep `edge_factor_calc`.
    const EXTRACTOR_FACTOR_PAYLOAD: &str = r##"          const float factor = boundary_wires_only ?
                                   1.0f :
                                   edge_factor_calc(face_normals[other_face],
                                                    face_normals[face]);
          vbo_data[medata->corner_a] = factor;
"##;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let base = env::temp_dir().join(format!(
                "boundary-wire-patcher-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let root = base.join("source/blender");
            for (rel, text) in [
                ("makesdna/DNA_mesh_types.h", DNA_ORIGINAL),
                ("makesrna/intern/rna_mesh.cc", RNA_ORIGINAL),
                (
                    "draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc",
                    EXTRACTOR_ORIGINAL,
                ),
            ] {
                let path = root.join(rel);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, text).unwrap();
            }
            Self(root)
        }
        fn bytes(&self) -> Vec<(PathBuf, Vec<u8>)> {
            [
                "makesdna/DNA_mesh_types.h",
                "makesrna/intern/rna_mesh.cc",
                "draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc",
            ]
            .iter()
            .map(|rel| {
                let path = self.0.join(rel);
                (path.clone(), fs::read(&path).unwrap_or_default())
            })
            .collect()
        }
        fn read(&self, rel: &str) -> String {
            fs::read_to_string(self.0.join(rel)).unwrap()
        }
        fn write(&self, rel: &str, text: &str) {
            fs::write(self.0.join(rel), text).unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0.parent().unwrap());
        }
    }

    #[test]
    fn applies_exact_four_edits_and_preserves_stock_branch() {
        let f = Fixture::new();
        assert!(
            apply(&f.0, true).is_err(),
            "check must fail before applying"
        );
        apply(&f.0, false).unwrap();
        assert_eq!(f.read("makesdna/DNA_mesh_types.h"), DNA_PATCHED);
        assert_eq!(f.read("makesrna/intern/rna_mesh.cc"), RNA_PATCHED);
        let extractor = f.read("draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc");
        assert_eq!(extractor, EXTRACTOR_PATCHED);
        assert_eq!(extractor.matches(EXTRACTOR_FACTOR_PAYLOAD).count(), 1);
        // Stock meshes retain the edge_factor_calc branch as the else arm;
        // the single-line stock assignment is gone from flagged extraction.
        assert!(extractor.contains(
            "edge_factor_calc(face_normals[other_face],\n                                                    face_normals[face])"
        ));
        assert!(!extractor.contains(
            "const float factor = edge_factor_calc(face_normals[other_face], face_normals[face]);"
        ));
        let dna = f.read("makesdna/DNA_mesh_types.h");
        assert_eq!(
            dna.matches("ME_NARWHAL_BOUNDARY_WIRES = 1 << 6,").count(),
            1
        );
        assert_eq!(
            dna.matches(
                "ME_FLAG_UNUSED_6 = ME_NARWHAL_BOUNDARY_WIRES, /* versioning compatibility */"
            )
            .count(),
            1
        );
        assert_eq!(
            f.read("makesrna/intern/rna_mesh.cc")
                .matches("\"narwhal_boundary_wires\"")
                .count(),
            1
        );
    }

    #[test]
    fn idempotent_second_run_has_identical_bytes_and_check_passes() {
        let f = Fixture::new();
        apply(&f.0, false).unwrap();
        let first = f.bytes();
        apply(&f.0, false).unwrap();
        assert_eq!(first, f.bytes());
        apply(&f.0, true).unwrap();
        assert_eq!(first, f.bytes());
        let states: Vec<_> = plan(&f.0)
            .unwrap()
            .iter()
            .flat_map(|file| {
                file.states
                    .iter()
                    .map(|(state, _)| *state)
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(states, vec![EditState::AlreadyPatched; 4]);
    }

    #[test]
    fn producer_mutation_replacing_boundary_factor_fails_complete_payload() {
        let f = Fixture::new();
        apply(&f.0, false).unwrap();
        // Producer mutant: flagged meshes fall back to plain
        // edge_factor_calc instead of the boundary-only 1.0f factor. The
        // complete expected payload is absent: check mode refuses and
        // writes nothing, and the exact-payload comparison fails.
        let rel = "draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc";
        let stock = "          const float factor = edge_factor_calc(face_normals[other_face], face_normals[face]);\n          vbo_data[medata->corner_a] = factor;\n";
        let mutated = f.read(rel).replacen(EXTRACTOR_FACTOR_PAYLOAD, stock, 1);
        assert!(!mutated.contains(EXTRACTOR_FACTOR_PAYLOAD));
        assert_ne!(mutated, EXTRACTOR_PATCHED);
        f.write(rel, &mutated);
        let before = f.bytes();
        assert!(apply(&f.0, true).is_err());
        assert_eq!(before, f.bytes());
        // Applying again completes the stock anchor and restores the exact
        // complete payload, after which check mode is GREEN.
        apply(&f.0, false).unwrap();
        assert_eq!(f.read(rel), EXTRACTOR_PATCHED);
        assert_eq!(f.read(rel).matches(EXTRACTOR_FACTOR_PAYLOAD).count(), 1);
        apply(&f.0, true).unwrap();
        // A changed installed factor value matches neither the stock anchor
        // nor the complete payload: both modes refuse without rewriting.
        let changed = f.read(rel).replacen("1.0f", "0.0f", 1);
        f.write(rel, &changed);
        let before = f.bytes();
        assert!(apply(&f.0, true).is_err());
        assert!(apply(&f.0, false).is_err());
        assert_eq!(before, f.bytes());
    }

    #[test]
    fn missing_or_duplicate_anchor_refuses_before_any_write() {
        for mutate in [
            // Missing second extractor anchor.
            |f: &Fixture| {
                let rel = "draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc";
                f.write(
                    rel,
                    &f.read(rel).replace("edge_factor_calc(", "changed_factor("),
                );
            },
            // Duplicate DNA anchor.
            |f: &Fixture| {
                let rel = "makesdna/DNA_mesh_types.h";
                f.write(rel, &format!("{}{}", DNA_ORIGINAL, DNA_ORIGINAL));
            },
        ] {
            let f = Fixture::new();
            mutate(&f);
            let before = f.bytes();
            let error = apply(&f.0, false).unwrap_err();
            assert!(error.starts_with("PATCH FAILED:"), "{error}");
            assert_eq!(before, f.bytes(), "no file may be written on refusal");
            assert!(apply(&f.0, true).is_err());
            assert_eq!(before, f.bytes());
        }
    }

    #[test]
    fn missing_file_refuses() {
        let f = Fixture::new();
        fs::remove_file(f.0.join("makesrna/intern/rna_mesh.cc")).unwrap();
        let before = f.bytes();
        let error = apply(&f.0, false).unwrap_err();
        assert!(error.contains("makesrna/intern/rna_mesh.cc"), "{error}");
        assert_eq!(before, f.bytes());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_source_refuses() {
        let f = Fixture::new();
        let rel = "makesdna/DNA_mesh_types.h";
        let target = f.0.parent().unwrap().join("elsewhere.h");
        fs::write(&target, DNA_ORIGINAL).unwrap();
        fs::remove_file(f.0.join(rel)).unwrap();
        std::os::unix::fs::symlink(&target, f.0.join(rel)).unwrap();
        let before = f.bytes();
        assert!(apply(&f.0, false).is_err());
        assert_eq!(before, f.bytes());
        assert_eq!(fs::read_to_string(&target).unwrap(), DNA_ORIGINAL);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_parent_dir_refuses_before_any_write() {
        let f = Fixture::new();
        let outside = f.0.parent().unwrap().join("outside-makesdna");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("DNA_mesh_types.h"), DNA_ORIGINAL).unwrap();
        // Replace the real makesdna dir with a symlink to an outside dir that
        // contains a correctly-anchored regular leaf.
        let inside = f.0.join("makesdna");
        fs::remove_dir_all(&inside).unwrap();
        std::os::unix::fs::symlink(&outside, &inside).unwrap();

        let before_rna = f.read("makesrna/intern/rna_mesh.cc");
        let before_extractor = f.read("draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc");
        let err = apply(&f.0, false).unwrap_err();
        assert!(err.contains("symlinked ancestor"), "{err}");
        // No file inside the source root was rewritten and the outside target
        // was not patched either.
        assert_eq!(before_rna, f.read("makesrna/intern/rna_mesh.cc"));
        assert_eq!(
            before_extractor,
            f.read("draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc")
        );
        assert_eq!(
            fs::read_to_string(outside.join("DNA_mesh_types.h")).unwrap(),
            DNA_ORIGINAL
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_root_refuses() {
        let f = Fixture::new();
        let link = f.0.parent().unwrap().join("linked-root");
        std::os::unix::fs::symlink(&f.0, &link).unwrap();
        let err = apply(&link, false).unwrap_err();
        assert!(err.contains("source root"), "{err}");
        // Original tree untouched.
        assert_eq!(f.read("makesdna/DNA_mesh_types.h"), DNA_ORIGINAL);
    }

    #[cfg(unix)]
    #[test]
    fn relative_and_dot_roots_apply_cleanly_while_symlink_above_root_refuses() {
        use std::sync::Mutex;
        static CWD_LOCK: Mutex<()> = Mutex::new(());
        let _guard = CWD_LOCK.lock().unwrap();
        let orig_cwd = env::current_dir().unwrap();

        // 1. Direct relative root (`source`)
        let f_rel = Fixture::new();
        let parent = f_rel.0.parent().unwrap();
        let rel_name = f_rel.0.file_name().unwrap();
        env::set_current_dir(parent).unwrap();
        let res_rel = apply(Path::new(rel_name), false);
        env::set_current_dir(&orig_cwd).unwrap();
        assert!(res_rel.is_ok(), "relative root failed: {res_rel:?}");
        assert!(
            f_rel
                .read("makesdna/DNA_mesh_types.h")
                .contains("ME_NARWHAL_BOUNDARY_WIRES")
        );

        // 2. Current directory root (`.`)
        let f_dot = Fixture::new();
        env::set_current_dir(&f_dot.0).unwrap();
        let res_dot = apply(Path::new("."), false);
        env::set_current_dir(&orig_cwd).unwrap();
        assert!(res_dot.is_ok(), "dot root failed: {res_dot:?}");
        assert!(
            f_dot
                .read("makesdna/DNA_mesh_types.h")
                .contains("ME_NARWHAL_BOUNDARY_WIRES")
        );

        // 3. Default relative path (`tools/blender-src/source/blender`)
        let f_def = Fixture::new();
        let def_base = f_def.0.parent().unwrap().join("default_cwd");
        let def_target = def_base.join("tools/blender-src/source/blender");
        fs::create_dir_all(def_target.parent().unwrap()).unwrap();
        fs::rename(&f_def.0, &def_target).unwrap();
        env::set_current_dir(&def_base).unwrap();
        let (default_root, check_only) = parse_args(std::iter::empty::<String>()).unwrap();
        assert!(!check_only);
        let res_def = apply(&default_root, false);
        env::set_current_dir(&orig_cwd).unwrap();
        assert!(res_def.is_ok(), "default relative root failed: {res_def:?}");
        assert!(
            fs::read_to_string(def_target.join("makesdna/DNA_mesh_types.h"))
                .unwrap()
                .contains("ME_NARWHAL_BOUNDARY_WIRES")
        );
        let _ = fs::remove_dir_all(&def_base);

        // 4. Symlinked ancestor above a relative root still refuses with zero writes
        let f_sym = Fixture::new();
        let sym_parent = f_sym.0.parent().unwrap();
        let link_dir = sym_parent.join("link_above");
        std::os::unix::fs::symlink(sym_parent, &link_dir).unwrap();
        let rel_via_link = PathBuf::from("link_above").join(f_sym.0.file_name().unwrap());
        env::set_current_dir(sym_parent).unwrap();
        let err = apply(&rel_via_link, false).unwrap_err();
        env::set_current_dir(&orig_cwd).unwrap();
        let _ = fs::remove_file(&link_dir);
        assert!(err.contains("symlinked root ancestor"), "{err}");
        assert_eq!(f_sym.read("makesdna/DNA_mesh_types.h"), DNA_ORIGINAL);
    }

    #[test]
    fn cli_accepts_source_flag_forms() {
        let parse = |args: &[&str]| {
            parse_args(args.iter().map(|s| s.to_string()))
                .map(|(p, c)| (p.display().to_string(), c))
        };

        assert_eq!(
            parse(&["--source", "/tmp/src"]).unwrap(),
            ("/tmp/src".to_string(), false)
        );
        assert_eq!(
            parse(&["--source=/tmp/src", "--check"]).unwrap(),
            ("/tmp/src".to_string(), true)
        );
        assert_eq!(
            parse(&["/tmp/src", "--check"]).unwrap(),
            ("/tmp/src".to_string(), true)
        );
        assert!(parse(&["--source"]).is_err());
        assert!(parse(&["--source", "a", "b"]).is_err());
        assert!(parse(&["--wat"]).is_err());
    }
}
