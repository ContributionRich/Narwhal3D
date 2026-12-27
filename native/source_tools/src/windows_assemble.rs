//! The `windows-release` CLI: exact assembly/verification (`windows_exact`), the legacy
//! portable-ZIP verifier, native identity probes and the deterministic ZIP writer.
//! The legacy Python-hosted `assemble` path was retired (step 4 of the Windows OCCT plan).
use crate::{pure_gate, windows_release::*};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub fn civil(epoch: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = epoch.div_euclid(86_400);
    let seconds = epoch.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        month,
        day,
        (seconds / 3600) as u32,
        (seconds / 60 % 60) as u32,
        (seconds % 60) as u32,
    )
}

/// Deterministic deflate ZIP of every file below `package`, rooted at its name.
pub fn write_zip(package: &Path, output: &Path, epoch: i64) -> R<()> {
    use zip::write::SimpleFileOptions;
    let (year, month, day, hour, minute, second) = civil(epoch.max(315_532_800));
    let stamp = zip::DateTime::from_date_and_time(
        year as u16,
        month as u8,
        day as u8,
        hour as u8,
        minute as u8,
        (second & !1) as u8,
    )
    .map_err(|e| e.to_string())?;
    let temporary = output.with_file_name(format!(
        "{}.part",
        output.file_name().unwrap().to_string_lossy()
    ));
    let _ = fs::remove_file(&temporary);
    let root = package.file_name().unwrap().to_string_lossy().into_owned();
    let mut writer = zip::ZipWriter::new(fs::File::create(&temporary).map_err(|e| e.to_string())?);
    for relative in walk_files(package)? {
        let path = package.join(&relative);
        let size = fs::metadata(&path).map_err(|e| e.to_string())?.len();
        let options = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(9))
            .last_modified_time(stamp)
            .unix_permissions(0o644)
            .large_file(size >= 0xffff_ffff);
        writer
            .start_file(format!("{root}/{relative}"), options)
            .map_err(|e| e.to_string())?;
        let mut file = fs::File::open(&path).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut writer).map_err(|e| e.to_string())?;
    }
    writer
        .finish()
        .map_err(|e| e.to_string())?
        .flush()
        .map_err(|e| e.to_string())?;
    fs::rename(&temporary, output).map_err(|e| e.to_string())?;
    let name = output.file_name().unwrap().to_string_lossy();
    fs::write(
        output.with_file_name(format!("{name}.sha256")),
        format!("{}  {name}\n", sha256_file(output)?),
    )
    .map_err(|e| e.to_string())
}

pub fn application_core_inputs(
    source: &Path,
    mode: &str,
    snapshot: &Path,
    library: Option<&Path>,
) -> R<()> {
    let inputs = json!(source_inventory(source, "application_core")?);
    match mode {
        "before" => {
            fs::write(snapshot, serde_json::to_vec(&inputs).unwrap()).map_err(|e| e.to_string())
        }
        "after" => {
            let before: Value =
                serde_json::from_slice(&fs::read(snapshot).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            if before != inputs {
                return Err("application-core source changed during build".into());
            }
            let library = library.ok_or("application-core library argument missing")?;
            verify_application_core_identity(library)?;
            let receipt = json!({"inputs": inputs, "sha256": sha256_file(library)?,
                                 "abi": APPLICATION_CORE_ABI, "history_abi": APPLICATION_CORE_HISTORY_ABI});
            fs::write(
                library.with_file_name("application-core-source.json"),
                serde_json::to_vec(&receipt).unwrap(),
            )
            .map_err(|e| e.to_string())
        }
        _ => Err("unknown application-core inventory mode".into()),
    }
}

fn value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> R<&'a str> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} requires a value"))
}

const USAGE: &str = "usage: windows-release verify <release> --expected-version V --expected-source-revision R [--source-root DIR]
       windows-release identity <application-core|ui-core|pure-core|platform-core|geometry-core|automation> <dll>
       windows-release app-core-inputs <source> <before|after> <snapshot> [library]";

fn cli(args: &[String]) -> R<()> {
    let command = args.first().map(String::as_str).ok_or(USAGE)?;
    let rest = &args[1..];
    match command {
        "assemble-exact" | "verify-exact" => return crate::windows_exact::cli(command, rest),
        "verify" => {
            let (mut release, mut version, mut revision) = (None, None, None);
            let mut source_root = pure_gate::project_root();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--expected-version" => {
                        version = Some(value(rest, &mut i, "--expected-version")?)
                    }
                    "--expected-source-revision" => {
                        revision = Some(value(rest, &mut i, "--expected-source-revision")?)
                    }
                    "--source-root" => {
                        source_root = PathBuf::from(value(rest, &mut i, "--source-root")?)
                    }
                    x if !x.starts_with("--") && release.is_none() => {
                        release = Some(PathBuf::from(x))
                    }
                    x => return Err(format!("unknown argument: {x}\n{USAGE}")),
                }
                i += 1;
            }
            let (Some(release), Some(version), Some(revision)) = (release, version, revision)
            else {
                return Err(USAGE.into());
            };
            verify_release(
                &release,
                &Expected {
                    version,
                    revision,
                    source_root: &source_root,
                },
            )?;
            println!("verified Narwhal 3D {version} Windows x86_64 prerelease");
        }
        "identity" => {
            let [kind, dll] = rest else {
                return Err(USAGE.into());
            };
            let dll = Path::new(dll);
            let record = match kind.as_str() {
                "application-core" => verify_application_core_identity(dll)?.record(),
                "ui-core" => verify_ui_core_identity(dll)?.record(),
                "pure-core" => pure_core_record(dll)?,
                "platform-core" => verify_platform_core_identity(dll)?.record(),
                "geometry-core" => verify_geometry_core_identity(dll)?.record(),
                "automation" => verify_automation_core_identity(dll)?.record(),
                x => return Err(format!("unknown identity kind: {x}")),
            };
            println!("{record}");
        }
        "app-core-inputs" => match rest {
            [source, mode, snapshot] => {
                application_core_inputs(Path::new(source), mode, Path::new(snapshot), None)?
            }
            [source, mode, snapshot, library] => application_core_inputs(
                Path::new(source),
                mode,
                Path::new(snapshot),
                Some(Path::new(library)),
            )?,
            _ => return Err(USAGE.into()),
        },
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

/// Entry point for `narwhal-source-tools windows-release ...`; returns the exit code.
pub fn main(args: &[String]) -> i32 {
    match cli(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("windows-release: error: {e}");
            2
        }
    }
}
