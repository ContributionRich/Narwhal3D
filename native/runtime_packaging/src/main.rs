// SPDX-License-Identifier: GPL-3.0-or-later
//! CLI entrypoint for offline host-bridge packaging provenance & candidate qualification.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;

use narwhal_runtime_packaging::host_core_abi_handshake;
use narwhal_runtime_packaging::install::qualify_installed_candidate;
use narwhal_runtime_packaging::launch::launch_installed_candidate;
use narwhal_runtime_packaging::provenance::{
    compute_patch_provenance, load_snapshot_sdk_pins, verify_header_symbol_manifest,
    ExpectedIdentity, PackagingError,
};

fn usage() -> &'static str {
    "Usage:\n  narwhal-runtime-packaging verify-source --repo-root PATH\n  narwhal-runtime-packaging qualify --install-root PATH --repo-root PATH --version VER --source-revision SHA40 --epoch N\n  narwhal-runtime-packaging launch (the qualify arguments) --runtime-tree PATH"
}

fn arg_value(args: &[String], flag: &str) -> Result<String, PackagingError> {
    let mut iter = args.iter();
    while let Some(item) = iter.next() {
        if item == flag {
            return iter.next().cloned().ok_or_else(|| {
                PackagingError::MalformedRecord(format!("missing value for {flag}"))
            });
        }
    }
    Err(PackagingError::MalformedRecord(format!(
        "missing required flag {flag}"
    )))
}

fn run() -> Result<(), PackagingError> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err(PackagingError::MalformedRecord(usage().into()));
    };

    match cmd {
        "verify-source" => {
            let repo_root = PathBuf::from(arg_value(&args[1..], "--repo-root")?);
            let prov = compute_patch_provenance(&repo_root)?;
            let header_path = repo_root.join("native/host_core/include/host_core.h");
            let header_text = fs::read_to_string(&header_path)
                .map_err(|e| PackagingError::Io(format!("cannot read host_core.h: {e}")))?;
            let symbols = verify_header_symbol_manifest(&header_text)?;
            let pins = load_snapshot_sdk_pins(
                &repo_root.join("packaging/linux-x86_64-snapshot-sdk.json"),
            )?;
            let abi = host_core_abi_handshake()?;
            println!(
                "verify-source OK: patch_inputs={} aggregate={} symbols={} abi={} snapshot_module={}",
                prov.inputs.len(),
                prov.aggregate_sha256,
                symbols.len(),
                abi,
                pins.module_sha256
            );
            Ok(())
        }
        "qualify" | "launch" => {
            let install_root = PathBuf::from(arg_value(&args[1..], "--install-root")?);
            let repo_root = PathBuf::from(arg_value(&args[1..], "--repo-root")?);
            let version = arg_value(&args[1..], "--version")?;
            let source_revision = arg_value(&args[1..], "--source-revision")?;
            let epoch_str = arg_value(&args[1..], "--epoch")?;
            let epoch = epoch_str
                .parse::<u64>()
                .map_err(|_| PackagingError::MalformedRecord("invalid --epoch".into()))?;

            let prov = compute_patch_provenance(&repo_root)?;
            let pins = load_snapshot_sdk_pins(
                &repo_root.join("packaging/linux-x86_64-snapshot-sdk.json"),
            )?;
            let expected = ExpectedIdentity {
                candidate_version: version,
                source_revision,
                build_source_date_epoch: epoch,
                patch_aggregate_sha256: prov.aggregate_sha256,
                snapshot_pins: pins,
            };
            if cmd == "launch" {
                let tree = PathBuf::from(arg_value(&args[1..], "--runtime-tree")?);
                let abi = launch_installed_candidate(&install_root, &tree, &expected)?;
                println!(
                    "launch OK: version={} abi={abi}",
                    expected.candidate_version
                );
                return Ok(());
            }
            let report = qualify_installed_candidate(&install_root, &expected)?;
            println!(
                "qualify OK: version={} abi={} markers={} symbols={} exports={} scope={}",
                report.candidate_version,
                report.host_core_abi_version,
                report.verified_marker_count,
                report.verified_symbol_count,
                report.verified_export_count,
                report.qualification_scope
            );
            Ok(())
        }
        _ => Err(PackagingError::MalformedRecord(usage().into())),
    }
}

fn main() {
    if let Err(err) = run() {
        eprintln!("narwhal-runtime-packaging: {err}");
        process::exit(1);
    }
}
