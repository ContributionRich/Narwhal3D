//! Install verified selection-core artifacts into this checkout.
//!
//! Replaces the activation half of `native/selection_core/qualify_snap_activation.py`.
//! Only the four named libraries are ever replaced. Each existing one is backed up
//! before the first change, and a failure restores our own bytes only: a library that
//! something else changed in the meantime is left alone and named in the receipt.

use crate::selection_core::{
    inspect_artifact, sha256_file, verify_directory_with_inspector, PlatformSpec, PLATFORMS,
};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Where the activation is when it calls its observer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Every backup exists; this library is replaced next.
    BeforeReplace,
    /// All four libraries are in place; called once for each.
    Installed,
}

struct Destination {
    spec: PlatformSpec,
    path: PathBuf,
}

/// The adapter's packaged directory, then the crate's own release output.
fn destinations(root: &Path) -> Vec<Destination> {
    let packaged = root.join("narwhal3d").join("native");
    let target = root.join("native").join("selection_core").join("target");
    let mut all: Vec<_> = PLATFORMS
        .into_iter()
        .map(|spec| Destination {
            spec,
            path: packaged.join(spec.filename),
        })
        .collect();
    all.extend(PLATFORMS.into_iter().map(|spec| Destination {
        spec,
        path: target.join(spec.target).join("release").join(spec.filename),
    }));
    all
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// The hash of the library at `path`, or `None` when there is none.
fn snapshot(path: &Path) -> Result<Option<String>, String> {
    if is_symlink(path) || path.parent().is_some_and(is_symlink) {
        return Err(format!(
            "refusing symlink activation path: {}",
            path.display()
        ));
    }
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot stat {}: {e}", path.display())),
        Ok(meta) if !meta.is_file() => Err(format!("not a regular file: {}", path.display())),
        Ok(_) => sha256_file(path).map(Some),
    }
}

/// Replace `destination` in one step, so a reader sees the old library or the new one.
fn atomic_copy(source: &Path, destination: &Path, sha256: &str) -> Result<(), String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let parent = destination
        .parent()
        .ok_or("activation path has no parent")?;
    let temporary = parent.join(format!(
        ".selection-activate-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let copy = || -> std::io::Result<()> {
        let mut input = fs::File::open(source)?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        std::io::copy(&mut input, &mut output)?;
        output.set_permissions(input.metadata()?.permissions())?;
        output.sync_all()
    };
    let replaced = copy().map_err(|e| e.to_string()).and_then(|()| {
        if sha256_file(&temporary)? != sha256 {
            return Err("copied bytes differ from the verified library".into());
        }
        fs::rename(&temporary, destination).map_err(|e| e.to_string())?;
        // The rename itself is durable only once its directory is.
        #[cfg(unix)]
        fs::File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(|e| e.to_string())?;
        Ok(())
    });
    if replaced.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    replaced.map_err(|e| format!("cannot install {}: {e}", destination.display()))
}

struct Installed {
    path: PathBuf,
    sha256: String,
    /// The previous library's backup and hash.
    previous: Option<(PathBuf, String)>,
}

fn roll_back(installed: &[Installed]) -> Vec<Value> {
    installed
        .iter()
        .rev()
        .map(|item| {
            let outcome = match snapshot(&item.path) {
                Ok(Some(now)) if now == item.sha256 => match &item.previous {
                    Some((backup, sha256)) => atomic_copy(backup, &item.path, sha256),
                    None => fs::remove_file(&item.path).map_err(|e| e.to_string()),
                }
                .map_or_else(|e| format!("failed: {e}"), |()| "restored".into()),
                _ => "refused: destination changed externally".into(),
            };
            json!({"path": item.path.display().to_string(), "outcome": outcome})
        })
        .collect()
}

fn write_receipt(directory: &Path, receipt: &Value) -> Result<(), String> {
    let path = directory.join("receipt.json");
    let text = serde_json::to_string_pretty(receipt).map_err(|e| e.to_string())? + "\n";
    let mut file =
        fs::File::create(&path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn install<F, O>(
    root: &Path,
    artifacts: &Path,
    work: &Path,
    inspector: &mut F,
    observe: &mut O,
    installed: &mut Vec<Installed>,
) -> Result<Value, String>
where
    F: FnMut(&Path, &str) -> Result<Value, String>,
    O: FnMut(Step, &Path) -> Result<(), String>,
{
    let crate_dir = root.join("native").join("selection_core");
    // Binds the libraries to the crate's current source, by hash, before anything changes.
    let manifest = verify_directory_with_inspector(artifacts, &crate_dir, &mut *inspector)?;
    let verified = |spec: &PlatformSpec| {
        manifest["artifacts"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|record| record["platform"] == spec.name)
            .and_then(|record| record["sha256"].as_str())
            .map(str::to_owned)
            .ok_or_else(|| format!("no verified library for {}", spec.name))
    };
    let destinations = destinations(root);
    let mut before = Vec::new();
    for (index, destination) in destinations.iter().enumerate() {
        let parent = destination.path.parent().ok_or("path has no parent")?;
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        before.push(match snapshot(&destination.path)? {
            None => None,
            Some(sha256) => {
                let backup = work.join(format!("{index}-{}", destination.spec.filename));
                fs::copy(&destination.path, &backup)
                    .map_err(|e| format!("cannot back up {}: {e}", destination.path.display()))?;
                if sha256_file(&backup)? != sha256 {
                    return Err(format!("backup differs: {}", destination.path.display()));
                }
                Some((backup, sha256))
            }
        });
    }
    for (destination, previous) in destinations.iter().zip(before) {
        observe(Step::BeforeReplace, &destination.path)?;
        if snapshot(&destination.path)?.as_ref() != previous.as_ref().map(|(_, sha256)| sha256) {
            return Err(format!(
                "activation path changed: {}",
                destination.path.display()
            ));
        }
        let sha256 = verified(&destination.spec)?;
        let source = artifacts
            .join(destination.spec.name)
            .join(destination.spec.filename);
        atomic_copy(&source, &destination.path, &sha256)?;
        installed.push(Installed {
            path: destination.path.clone(),
            sha256,
            previous,
        });
    }
    for item in installed.iter() {
        observe(Step::Installed, &item.path)?;
    }
    for item in installed.iter() {
        if snapshot(&item.path)?.as_ref() != Some(&item.sha256) {
            return Err(format!(
                "installed library changed: {}",
                item.path.display()
            ));
        }
    }
    if verify_directory_with_inspector(artifacts, &crate_dir, inspector)? != manifest {
        return Err("selection-core artifacts changed during activation".into());
    }
    Ok(manifest)
}

/// [`activate`] with its artifact inspector and load check supplied by the caller.
/// Returns the receipt; its directory keeps the backups.
pub fn activate_with<F, O>(
    root: &Path,
    artifacts: &Path,
    mut inspector: F,
    mut observe: O,
) -> Result<Value, String>
where
    F: FnMut(&Path, &str) -> Result<Value, String>,
    O: FnMut(Step, &Path) -> Result<(), String>,
{
    let target = root.join("native").join("selection_core").join("target");
    fs::create_dir_all(&target).map_err(|e| format!("cannot create {}: {e}", target.display()))?;
    let lock = fs::File::create(target.join("selection-activation.lock"))
        .map_err(|e| format!("cannot open the activation lock: {e}"))?;
    lock.try_lock()
        .map_err(|e| format!("another activation is running: {e}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let work = target.join(format!("selection-activation-{stamp}"));
    fs::create_dir(&work).map_err(|e| format!("cannot create {}: {e}", work.display()))?;

    let mut installed = Vec::new();
    let result = install(
        root,
        artifacts,
        &work,
        &mut inspector,
        &mut observe,
        &mut installed,
    );
    let mut receipt = json!({
        "schema": 1,
        "status": "passed",
        "directory": work.display().to_string(),
        "installed": installed.iter().map(|item| json!({
            "path": item.path.display().to_string(),
            "sha256": item.sha256,
            "previous_sha256": item.previous.as_ref().map(|(_, sha256)| sha256),
            "backup": item.previous.as_ref().map(|(backup, _)| backup.display().to_string()),
        })).collect::<Vec<_>>(),
    });
    let recorded = result.and_then(|manifest| {
        receipt["source_aggregate_sha256"] = manifest["source_aggregate_sha256"].clone();
        write_receipt(&work, &receipt)
    });
    match recorded {
        Ok(()) => Ok(receipt),
        Err(error) => {
            receipt["status"] = json!("failed");
            receipt["error"] = json!(error);
            receipt["rollback"] = json!(roll_back(&installed));
            let kept: Vec<_> = receipt["rollback"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|item| item["outcome"] != "restored")
                .map(|item| format!("; {} {}", item["path"], item["outcome"]))
                .collect();
            write_receipt(&work, &receipt)?;
            Err(format!("{error}{}", kept.concat()))
        }
    }
}

type ClippedQuery = unsafe extern "C" fn(
    *const f64,
    *const f64,
    usize,
    *const u64,
    usize,
    f64,
    f64,
    *const f64,
    *mut u64,
    *mut f64,
    *mut f64,
    *mut u8,
) -> i32;

/// Load a library through the system loader and ask its clipping export for three
/// segments whose nearest points are known: one crosses the near plane, one needs the
/// perspective correction, and one has both ends outside the view.
pub fn check_clipping(path: &Path) -> Result<(), String> {
    let matrix: [f64; 16] = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., -2., 0., 0., 1., 0.,
    ];
    let failed = |e: libloading::Error| format!("cannot load {}: {e}", path.display());
    // SAFETY: the caller has matched this library to its verified hash. The signature is
    // the export's, and every pointer covers the lengths passed with it.
    unsafe {
        let library = libloading::Library::new(path).map_err(failed)?;
        let query: libloading::Symbol<'_, ClippedQuery> = library
            .get(b"narwhal_nearest_projected_polylines_clipped_f64\0")
            .map_err(failed)?;
        for (points, expected) in [
            ([0., -1., -1., 0., 1., 3.], 0.5),
            ([-1., 0., 1., 2., 0., 4.], 1. / 3.),
            ([-100., 0., 2., 100., 0., 2.], 0.5),
        ] {
            let (mut segment, mut t, mut distance, mut valid) =
                (u64::MAX, f64::NAN, f64::INFINITY, 0);
            let code = query(
                matrix.as_ptr(),
                points.as_ptr(),
                2,
                [0, 2].as_ptr(),
                1,
                800.,
                600.,
                [400., 300.].as_ptr(),
                &mut segment,
                &mut t,
                &mut distance,
                &mut valid,
            );
            let near = (t - expected).abs() < 1e-12 && distance < 1e-10;
            if code != 0 || segment != 0 || valid != 1 || !near {
                return Err(format!(
                    "{} answers {points:?} with t={t}, distance={distance}, code {code}",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

/// Install the libraries in `artifacts` and load the one this system can run.
pub fn activate(root: &Path, artifacts: &Path) -> Result<Value, String> {
    let name = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let host = PLATFORMS
        .into_iter()
        .find(|spec| spec.name == name)
        .ok_or("selection-core has no library for this system")?;
    activate_with(root, artifacts, inspect_artifact, |step, path| {
        if step == Step::Installed && path.ends_with(host.filename) {
            check_clipping(path)?;
        }
        Ok(())
    })
}
