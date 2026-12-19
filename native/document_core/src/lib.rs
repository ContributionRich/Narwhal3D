// SPDX-License-Identifier: GPL-3.0-or-later

pub mod blocks;
pub mod container;
pub mod png;
pub mod preview;
pub mod proxy;
pub mod sha256;
pub mod shadow;
pub mod units;
pub mod zlib;

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

pub const PROGRAM_NAME: &str = "narwhal-document-core";
pub const PROTOCOL_VERSION: &str = "narwhal-document-core 1";

pub fn run<I>(args: I, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32
where
    I: IntoIterator<Item = OsString>,
{
    let args: Vec<OsString> = args.into_iter().collect();
    if args.len() == 1 && args[0] == "--version" {
        if writeln!(stdout, "{PROTOCOL_VERSION}").is_err() {
            return 1;
        }
        return 0;
    }

    if args.len() == 1 && args[0] == "--capabilities" {
        return if writeln!(
            stdout,
            "display-proxy-equivalence-v1\nfile-preview-v1\nfile-preview-tile-v1\nfile-preview-prepare-v1\nmirror-shadow-v1\ncustom-units-v1"
        )
        .is_ok()
        {
            0
        } else {
            1
        };
    }
    if let [command, left, right] = args.as_slice() {
        if command == "compare-display-proxies" {
            return match proxy::compare_files(&PathBuf::from(left), &PathBuf::from(right)) {
                Ok(equal) => {
                    if writeln!(stdout, "{}", if equal { "equal" } else { "different" }).is_ok() {
                        0
                    } else {
                        1
                    }
                }
                Err(error) => {
                    let _ = writeln!(stderr, "display-proxy comparison: {error}");
                    1
                }
            };
        }
    }
    if let Some(code) = units_command(&args, stdout, stderr) {
        return code;
    }
    if let Some(code) = shadow_command(&args, stdout, stderr) {
        return code;
    }
    if let [command, input, output, size] = args.as_slice() {
        if command == "thumbnail" {
            let side = size.to_str().and_then(|text| text.parse::<u32>().ok());
            let result = match side {
                Some(side) => {
                    preview::write_thumbnail(&PathBuf::from(input), &PathBuf::from(output), side)
                }
                None => Err("thumbnail size is not a number".to_string()),
            };
            return report_preview(result, stderr);
        }
    }
    if let [command, document, image, kind, output] = args.as_slice() {
        if command == "prepare-preview" {
            let result = preview::prepare_preview_from_png(
                &PathBuf::from(document),
                &PathBuf::from(image),
                &kind.to_string_lossy(),
                &PathBuf::from(output),
            );
            return report_preview(result, stderr);
        }
    }
    if let [command, document, capture] = args.as_slice() {
        if command == "embed-preview" {
            let result =
                preview::embed_preview_from_png(&PathBuf::from(document), &PathBuf::from(capture));
            return report_preview(result, stderr);
        }
        if command == "embed-tile-preview" {
            let result = preview::embed_tile_preview_from_png(
                &PathBuf::from(document),
                &PathBuf::from(capture),
            );
            return report_preview(result, stderr);
        }
    }
    let result = match args.as_slice() {
        [command, staging, target] if command == "pack" => {
            container::pack(&PathBuf::from(staging), &PathBuf::from(target))
        }
        [command, source, output] if command == "unpack" => {
            container::unpack(&PathBuf::from(source), &PathBuf::from(output))
        }
        [command, source] if command == "inspect" => {
            container::inspect(&PathBuf::from(source), stdout)
        }
        _ => {
            let _ = writeln!(
                stderr,
                "usage: {PROGRAM_NAME} --version | pack <staging-dir> <target-file> | unpack <source-file> <output-dir> | inspect <source-file> | --capabilities | compare-display-proxies <saved.bin> <canonical.bin> | thumbnail <file> <output.png> <size> | embed-preview <document.3dm> <capture.png> | embed-tile-preview <document.3dm> <render.png> | prepare-preview <document> <image.png> tile|capture <output> | read-units <document.3dm> [metadata] | write-units <document.3dm> <meters-per-unit> <name> | shadow-diff <native.nwmrc> <rhino3dm.nwmrc> | shadow-record <dir> key=value... | shadow-summary <dir> | shadow-evaluate [--campaign <manifest.tsv>] <dir>"
            );
            return 2;
        }
    };

    match result {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(stderr, "{PROGRAM_NAME}: {error}");
            1
        }
    }
}

fn report_preview(result: Result<(), String>, stderr: &mut dyn Write) -> i32 {
    match result {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(stderr, "{PROGRAM_NAME}: {error}");
            1
        }
    }
}

/// `read-units <document> [metadata]`: the custom unit to adopt on open as one JSON line, or
/// `null` to keep the document's metadata. `write-units <document> <meters> <name>` stores it.
fn units_command(args: &[OsString], stdout: &mut dyn Write, stderr: &mut dyn Write) -> Option<i32> {
    let result = match args {
        [command, document, rest @ ..]
            if command == "read-units"
                && (rest.is_empty() || (rest.len() == 1 && rest[0] == "metadata")) =>
        {
            units::read_custom_units(&PathBuf::from(document), !rest.is_empty()).and_then(|units| {
                let line = units.map_or_else(|| "null".into(), |units| units.to_json());
                writeln!(stdout, "{line}").map_err(|error| error.to_string())
            })
        }
        [command, document, meters, name] if command == "write-units" => {
            match (meters.to_str().map(str::parse::<f64>), name.to_str()) {
                (Some(Ok(meters_per_unit)), Some(name)) => units::write_custom_units(
                    &PathBuf::from(document),
                    &units::CustomUnits {
                        meters_per_unit,
                        name: name.into(),
                    },
                ),
                _ => Err("write-units needs a numeric scale and a Unicode name".into()),
            }
        }
        _ => return None,
    };
    Some(report_preview(result, stderr))
}

/// Native save shadow evidence (`shadow`): record diff, ledger summary, S4 flip criteria.
fn shadow_command(
    args: &[OsString],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Option<i32> {
    let result = match args {
        [command, native, rhino3dm] if command == "shadow-diff" => {
            let read = |path: &OsString| {
                std::fs::read(path).map_err(|e| format!("{}: {e}", PathBuf::from(path).display()))
            };
            read(native)
                .and_then(|a| read(rhino3dm).map(|b| (a, b)))
                .and_then(|(a, b)| shadow::diff(&a, &b))
                .map(|diff| (diff.to_json(), 0))
        }
        [command, dir, rest @ ..] if command == "shadow-record" => shadow_record(dir, rest),
        [command, dir] if command == "shadow-summary" => shadow::read_ledger(&PathBuf::from(dir))
            .map(|(entries, malformed)| (shadow::summary(&entries, malformed), 0)),
        [command, dir] if command == "shadow-evaluate" => shadow::read_ledger(&PathBuf::from(dir))
            .map(|(entries, _)| {
                let (met, criteria) = shadow::evaluate(&entries);
                (
                    shadow::evaluation_report(met, &criteria),
                    if met { 0 } else { 3 },
                )
            }),
        [command, flag, manifest, dir] if command == "shadow-evaluate" && flag == "--campaign" => {
            std::fs::read_to_string(manifest)
                .map_err(|e| format!("{}: {e}", PathBuf::from(manifest).display()))
                .and_then(|text| shadow::parse_campaign(&text))
                .and_then(|campaign| {
                    shadow::read_ledger(&PathBuf::from(dir)).map(|(entries, _)| {
                        let (met, criteria) = shadow::evaluate_campaign(&entries, &campaign);
                        (
                            shadow::evaluation_report(met, &criteria),
                            if met { 0 } else { 3 },
                        )
                    })
                })
        }
        _ => return None,
    };
    Some(match result {
        Ok((text, code)) => {
            if writeln!(stdout, "{}", text.trim_end()).is_ok() {
                code
            } else {
                1
            }
        }
        Err(error) => {
            let _ = writeln!(stderr, "{PROGRAM_NAME}: {error}");
            1
        }
    })
}

/// `shadow-record <dir> mode=.. outcome=.. stage=.. interactive=0|1 library=.. seconds=..
/// reason=.. [native=<stream> rhino3dm=<stream>]`: one ledger line (and a mismatch diagnostic).
fn shadow_record(dir: &OsString, args: &[OsString]) -> Result<(String, i32), String> {
    let mut job = shadow::Job::default();
    let (mut native, mut rhino3dm) = (None, None);
    for arg in args {
        let text = arg
            .to_str()
            .ok_or("shadow-record arguments must be UTF-8")?;
        let (key, value) = text
            .split_once('=')
            .ok_or_else(|| format!("not key=value: {text}"))?;
        match key {
            "mode" => job.mode = value.into(),
            "outcome" => job.outcome = value.into(),
            "stage" => job.stage = value.into(),
            "interactive" => job.interactive = value == "1",
            "library" => job.library = value.into(),
            "seconds" => job.seconds = value.parse().ok(),
            "reason" => job.reason = value.into(),
            "native" => {
                native = Some(std::fs::read(value).map_err(|e| format!("native stream: {e}"))?)
            }
            "rhino3dm" => {
                rhino3dm = Some(std::fs::read(value).map_err(|e| format!("rhino3dm stream: {e}"))?)
            }
            _ => return Err(format!("unknown shadow-record field {key}")),
        }
    }
    let streams = match (&native, &rhino3dm) {
        (Some(a), Some(b)) => Some((a.as_slice(), b.as_slice())),
        (None, None) => None,
        _ => return Err("shadow-record needs both record streams or neither".into()),
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    shadow::record(&PathBuf::from(dir), &job, streams, now).map(|line| (line, 0))
}

pub fn process_main() -> i32 {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run(std::env::args_os().skip(1), &mut stdout, &mut stderr)
}
