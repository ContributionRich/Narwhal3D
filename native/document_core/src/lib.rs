// SPDX-License-Identifier: GPL-3.0-or-later

pub mod container;
pub mod png;
pub mod preview;
pub mod proxy;
pub mod sha256;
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
        return if writeln!(stdout, "display-proxy-equivalence-v1\nfile-preview-v1").is_ok() {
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
    if let [command, document, capture] = args.as_slice() {
        if command == "embed-preview" {
            let result =
                preview::embed_preview_from_png(&PathBuf::from(document), &PathBuf::from(capture));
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
                "usage: {PROGRAM_NAME} --version | pack <staging-dir> <target-file> | unpack <source-file> <output-dir> | inspect <source-file> | --capabilities | compare-display-proxies <saved.bin> <canonical.bin> | thumbnail <file> <output.png> <size> | embed-preview <document.3dm> <capture.png>"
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

pub fn process_main() -> i32 {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run(std::env::args_os().skip(1), &mut stdout, &mut stderr)
}
