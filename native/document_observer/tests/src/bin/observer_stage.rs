//! CLI for validating and staging a source-bound, runtime-qualified document observer pair.

use compact_observer_check::staging;
use std::{env, path::PathBuf, process::ExitCode};

const USAGE: &str = "\
Usage:
  observer-stage selected-host --platform <PLATFORM> [--sdk-source <stock|snapshot>]
  observer-stage validate --source-root <PATH> --native-dir <PATH> --platform <PLATFORM>
      [--observer-dir <PATH>] [--core-path <PATH>] [--sdk-source <stock|snapshot>]
  observer-stage stage --source-root <PATH> --native-dir <PATH> --app-root <PATH> --platform <PLATFORM>
      [--observer-dir <PATH>] [--core-path <PATH>] [--sdk-source <stock|snapshot>]
";

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(subcommand) = args.first().map(String::as_str) else {
        return Err(USAGE.to_string());
    };
    if matches!(subcommand, "-h" | "--help") {
        print!("{USAGE}");
        return Ok(());
    }

    let mut source_root: Option<PathBuf> = None;
    let mut native_dir: Option<PathBuf> = None;
    let mut app_root: Option<PathBuf> = None;
    let mut platform: Option<String> = None;
    let mut observer_dir: Option<PathBuf> = None;
    let mut core_path: Option<PathBuf> = None;
    let mut sdk_source = "stock".to_string();

    let mut i = 1;
    while i < args.len() {
        let flag = args[i].as_str();
        let next_str = |idx: &mut usize, name: &str| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("missing value for {name}"))
        };
        match flag {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            "--source-root" => {
                source_root = Some(PathBuf::from(next_str(&mut i, "--source-root")?))
            }
            "--native-dir" => native_dir = Some(PathBuf::from(next_str(&mut i, "--native-dir")?)),
            "--app-root" => app_root = Some(PathBuf::from(next_str(&mut i, "--app-root")?)),
            "--platform" => platform = Some(next_str(&mut i, "--platform")?),
            "--observer-dir" => {
                observer_dir = Some(PathBuf::from(next_str(&mut i, "--observer-dir")?))
            }
            "--core-path" => core_path = Some(PathBuf::from(next_str(&mut i, "--core-path")?)),
            "--sdk-source" => sdk_source = next_str(&mut i, "--sdk-source")?,
            other => return Err(format!("unrecognized argument: {other}")),
        }
        i += 1;
    }

    match subcommand {
        "selected-host" => {
            let plat = platform.ok_or_else(|| "--platform is required".to_string())?;
            let host = staging::selected_host(&plat, &sdk_source)?;
            println!("{host}");
            Ok(())
        }
        "validate" => {
            let src = source_root.ok_or_else(|| "--source-root is required".to_string())?;
            let nat = native_dir.ok_or_else(|| "--native-dir is required".to_string())?;
            let plat = platform.ok_or_else(|| "--platform is required".to_string())?;
            let (library, _) = staging::validate(
                &src,
                &nat,
                &plat,
                observer_dir.as_deref(),
                core_path.as_deref(),
                &sdk_source,
            )?;
            println!("{}", library.display());
            Ok(())
        }
        "stage" => {
            let src = source_root.ok_or_else(|| "--source-root is required".to_string())?;
            let nat = native_dir.ok_or_else(|| "--native-dir is required".to_string())?;
            let app = app_root.ok_or_else(|| "--app-root is required".to_string())?;
            let plat = platform.ok_or_else(|| "--platform is required".to_string())?;
            let result = staging::stage(
                &src,
                &nat,
                &app,
                &plat,
                observer_dir.as_deref(),
                core_path.as_deref(),
                &sdk_source,
            )?;
            println!("{}", result.to_json());
            Ok(())
        }
        other => Err(format!("unknown subcommand: {other}\n{USAGE}")),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
