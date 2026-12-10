// SPDX-License-Identifier: GPL-3.0-or-later
//! Interactive qualification only: this executable never drives or bypasses the dialog.
//! Links the already-built platform_core library; see README.md for commands.

#[cfg(any(windows, test))]
mod qualification {
    use std::ffi::OsString;
    use std::path::PathBuf;

    const MAX_ARGUMENT_BYTES: usize = 16 * 1024;
    pub const READY_LIMIT: usize = 256 * 1024;
    pub const RESULT_LIMIT: usize = 4 * 1024 * 1024;
    pub const OUTPUT_LIMIT: usize = 512 * 1024;

    #[derive(Debug, PartialEq, Eq)]
    pub struct Options {
        pub kind: String,
        pub directory: PathBuf,
        pub receipt: PathBuf,
    }

    pub fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Options, String> {
        let mut kind = None;
        let mut directory = None;
        let mut receipt = None;
        let mut arguments = arguments.into_iter();
        while let Some(flag) = arguments.next() {
            let value = arguments.next().ok_or("Every flag requires a value")?;
            let value = value
                .into_string()
                .map_err(|_| "Arguments must be Unicode")?;
            if value.is_empty() || value.len() > MAX_ARGUMENT_BYTES || value.contains('\0') {
                return Err("Argument is empty, contains NUL, or exceeds 16 KiB".into());
            }
            let slot = match flag.to_str() {
                Some("--kind") => &mut kind,
                Some("--directory") => &mut directory,
                Some("--receipt") => &mut receipt,
                _ => return Err(format!("Unknown flag: {flag:?}")),
            };
            if slot.replace(value).is_some() {
                return Err(format!("Duplicate flag: {flag:?}"));
            }
        }
        let kind = kind.ok_or("Missing --kind picture|open|save")?;
        if !matches!(kind.as_str(), "picture" | "open" | "save") {
            return Err("--kind must be picture, open, or save".into());
        }
        Ok(Options {
            kind,
            directory: PathBuf::from(directory.ok_or("Missing --directory ABS")?),
            receipt: PathBuf::from(receipt.ok_or("Missing --receipt ABS")?),
        })
    }

    pub fn filters(kind: &str) -> &'static [(&'static str, &'static str)] {
        match kind {
            "picture" => &[(
                "Images and PDF (PNG, JPEG, PDF)",
                "*.png *.jpg *.jpeg *.pdf *.PDF",
            )],
            "open" => &[
                (
                    "Supported files",
                    "*.narwhal *.3dm *.step *.stp *.dxf *.svg *.cdr *.pdf *.ai *.obj *.stl",
                ),
                ("Narwhal 3D Projects", "*.narwhal"),
                ("3DM Interchange", "*.3dm"),
            ],
            "save" => &[
                ("Narwhal 3D Projects", "*.narwhal"),
                ("3DM Models", "*.3dm"),
            ],
            _ => unreachable!("kind is validated before selecting filters"),
        }
    }

    pub fn json_string(text: &str) -> String {
        use std::fmt::Write as _;
        let mut result = String::from("\"");
        for ch in text.chars() {
            match ch {
                '"' => result.push_str("\\\""),
                '\\' => result.push_str("\\\\"),
                '\u{0}'..='\u{1f}' => write!(&mut result, "\\u{:04x}", ch as u32).unwrap(),
                _ => result.push(ch),
            }
        }
        result.push('"');
        result
    }

    pub fn ready_path(receipt: &std::path::Path) -> PathBuf {
        let mut path = receipt.as_os_str().to_os_string();
        path.push(".ready.json");
        PathBuf::from(path)
    }

    pub fn write_receipt(path: &std::path::Path, body: &str, limit: usize) -> Result<(), String> {
        use std::io::Write as _;
        if body.len() > limit {
            return Err(format!("Receipt exceeds {limit} bytes"));
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| format!("Cannot create receipt {}: {e}", path.display()))?;
        file.write_all(body.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("Cannot finish receipt {}: {e}", path.display()))
    }

    pub fn status_name(status: i32) -> &'static str {
        match status {
            0 => "OK",
            1 => "CANCEL",
            2 => "UNAVAILABLE",
            3 => "ERROR",
            _ => "UNKNOWN",
        }
    }

    #[cfg(windows)]
    pub fn run(options: Options) -> Result<(), String> {
        use std::io::Write as _;
        use std::mem::size_of;
        if !options.directory.is_absolute() || !options.directory.is_dir() {
            return Err("--directory must be an existing absolute Windows directory".into());
        }
        if !options.receipt.is_absolute() || !options.receipt.parent().is_some_and(|p| p.is_dir()) {
            return Err("--receipt must be absolute with an existing parent directory".into());
        }
        if options.receipt.try_exists().map_err(|e| e.to_string())? {
            return Err("Result receipt already exists; choose a fresh receipt path".into());
        }
        // Header-compatible C ABI records; no Rust allocation crosses the boundary.
        let start = if options.kind == "save" {
            options.directory.join("Untitled.narwhal")
        } else {
            options.directory.clone()
        };
        let start = start.to_str().ok_or("Start path is not Unicode")?;
        let title = format!(
            "Narwhal platform qualification - {} - PID {}",
            options.kind,
            std::process::id()
        );
        let pairs: Vec<_> = filters(&options.kind)
            .iter()
            .map(|(description, glob)| abi::Filter {
                struct_size: size_of::<abi::Filter>() as u32,
                abi_version: 1,
                description: abi::text(description),
                glob: abi::text(glob),
            })
            .collect();
        let mut output = vec![0_u8; OUTPUT_LIMIT];
        let request = abi::Request {
            struct_size: size_of::<abi::Request>() as u32,
            abi_version: 1,
            dialog_kind: if options.kind == "save" { 2 } else { 1 },
            reserved: 0,
            owner_window: 0,
            title: abi::text(&title),
            start_path: abi::text(start),
            filters: pairs.as_ptr(),
            filter_count: pairs.len(),
            output: output.as_mut_ptr(),
            output_capacity: output.len(),
        };
        let mut result = abi::ResultRecord::default();
        let metadata = format!(
            "\"pid\":{},\"kind\":{},\"title\":{},\"directory\":{},\"start_path\":{}",
            std::process::id(),
            json_string(&options.kind),
            json_string(&title),
            json_string(
                options
                    .directory
                    .to_str()
                    .ok_or("Directory is not Unicode")?
            ),
            json_string(start)
        );
        let ready = format!("{{\"phase\":\"ready-to-invoke\",{metadata}}}\n");
        write_receipt(&ready_path(&options.receipt), &ready, READY_LIMIT)?;
        print!("{ready}");
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        // SAFETY: All request slices and writable buffers remain live for this blocking call.
        let returned = unsafe { abi::narwhal_platform_file_dialog_v1(&request, &mut result) };
        let path = if result.status == 0
            && result.retry_token == 0
            && result.written_length < output.len()
            && output[result.written_length] == 0
        {
            let value = std::str::from_utf8(&output[..result.written_length])
                .map_err(|e| format!("ABI returned invalid UTF-8: {e}"))?;
            json_string(value)
        } else {
            "null".into()
        };
        if result.retry_token != 0 {
            // SAFETY: The token was produced by the dialog; do not leak retained results.
            unsafe {
                abi::narwhal_platform_dialog_result_discard_v1(result.retry_token);
            }
        }
        let receipt = format!("{{\"phase\":\"result\",{metadata},\"return_status\":{returned},\"status\":{},\"status_name\":{},\"path\":{path},\"selected_filter_index\":{},\"required_capacity\":{},\"written_length\":{},\"error_code\":{},\"system_error\":{},\"retry_token\":{}}}\n",
            result.status, json_string(status_name(result.status)), result.selected_filter_index,
            result.required_capacity, result.written_length, result.error_code, result.system_error, result.retry_token);
        write_receipt(&options.receipt, &receipt, RESULT_LIMIT)?;
        print!("{receipt}");
        if returned != result.status
            || !matches!(result.status, 0 | 1)
            || (result.status == 0 && path == "null")
        {
            return Err("Dialog or ABI failure; inspect result receipt".into());
        }
        Ok(())
    }

    #[cfg(windows)]
    mod abi {
        // Mirrors include/narwhal_platform_core.h, ABI v1. Links the production
        // library (static archive on GNU, cdylib via raw-dylib on MSVC so link.exe
        // does not hit duplicate std/core symbols), never a copied implementation.
        #[repr(C)]
        pub struct Text {
            data: *const u8,
            length: usize,
        }
        pub fn text(value: &str) -> Text {
            Text {
                data: value.as_ptr(),
                length: value.len(),
            }
        }
        #[repr(C)]
        pub struct Filter {
            pub struct_size: u32,
            pub abi_version: u32,
            pub description: Text,
            pub glob: Text,
        }
        #[repr(C)]
        pub struct Request {
            pub struct_size: u32,
            pub abi_version: u32,
            pub dialog_kind: u32,
            pub reserved: u32,
            pub owner_window: usize,
            pub title: Text,
            pub start_path: Text,
            pub filters: *const Filter,
            pub filter_count: usize,
            pub output: *mut u8,
            pub output_capacity: usize,
        }
        #[repr(C)]
        #[derive(Default)]
        pub struct ResultRecord {
            pub struct_size: u32,
            pub abi_version: u32,
            pub status: i32,
            pub error_code: u32,
            pub system_error: u32,
            pub selected_filter_index: u32,
            pub required_capacity: usize,
            pub written_length: usize,
            pub retry_token: u64,
        }
        #[cfg_attr(
            all(windows, target_env = "msvc"),
            link(name = "narwhal_platform_core", kind = "raw-dylib")
        )]
        #[cfg_attr(
            all(windows, not(target_env = "msvc")),
            link(name = "narwhal_platform_core", kind = "static")
        )]
        extern "C" {
            pub fn narwhal_platform_file_dialog_v1(
                request: *const Request,
                result: *mut ResultRecord,
            ) -> i32;
            pub fn narwhal_platform_dialog_result_discard_v1(token: u64) -> i32;
        }

        // Static archives do not carry their native link dependencies to Rust consumers.
        #[cfg(not(target_env = "msvc"))]
        #[link(name = "comdlg32")]
        #[link(name = "user32")]
        #[link(name = "kernel32")]
        extern "system" {}
    }
}

#[cfg(windows)]
fn run() -> Result<(), String> {
    qualification::parse(std::env::args_os().skip(1)).and_then(qualification::run)
}

#[cfg(not(windows))]
fn run() -> Result<(), String> {
    Err("UNAVAILABLE: qualify_windows_dialogs requires native Windows; no dialog was opened".into())
}

fn main() {
    let result = run();
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::qualification::*;

    #[cfg(not(windows))]
    #[test]
    fn non_windows_reports_unavailable_without_opening_a_dialog() {
        assert_eq!(
            super::run().unwrap_err(),
            "UNAVAILABLE: qualify_windows_dialogs requires native Windows; no dialog was opened"
        );
    }

    #[test]
    fn parses_exact_flags_and_rejects_ambiguous_or_unbounded_arguments() {
        let args = [
            "--kind",
            "picture",
            "--directory",
            r"C:\設計",
            "--receipt",
            r"C:\probe\picture.json",
        ];
        let options = parse(args.map(Into::into)).unwrap();
        assert_eq!(options.kind, "picture");
        assert_eq!(options.directory.to_str(), Some(r"C:\設計"));
        for args in [
            vec!["--kind", "unknown"],
            vec!["--kind"],
            vec!["--wrong", "x"],
            vec![
                "--kind",
                "open",
                "--kind",
                "save",
                "--directory",
                "C:\\fixtures",
                "--receipt",
                "C:\\receipts\\case.json",
            ],
            vec!["--directory", "nul\0name"],
        ] {
            assert!(parse(args.into_iter().map(Into::into)).is_err());
        }
        assert!(parse(["--kind".into(), "x".repeat(16 * 1024 + 1).into()]).is_err());
    }

    #[test]
    fn filter_inputs_are_raw_actual_spacejoined_patterns_not_pre_normalized() {
        assert_eq!(
            filters("picture"),
            &[(
                "Images and PDF (PNG, JPEG, PDF)",
                "*.png *.jpg *.jpeg *.pdf *.PDF"
            )]
        );
        assert_eq!(
            filters("open")[1..],
            [
                ("Narwhal 3D Projects", "*.narwhal"),
                ("3DM Interchange", "*.3dm")
            ]
        );
        assert!(filters("open")[0].1.contains("*.narwhal *.3dm"));
        assert_eq!(
            filters("save"),
            &[
                ("Narwhal 3D Projects", "*.narwhal"),
                ("3DM Models", "*.3dm")
            ]
        );
    }

    #[test]
    fn json_and_marker_paths_preserve_unicode_and_escape_control_characters() {
        assert_eq!(
            json_string("C:\\設計\"\n\t\0🐋"),
            "\"C:\\\\設計\\\"\\u000a\\u0009\\u0000🐋\""
        );
        assert_eq!(
            ready_path(std::path::Path::new("case.json")),
            std::path::Path::new("case.json.ready.json")
        );
        assert_eq!(status_name(1), "CANCEL");
        assert_eq!(status_name(3), "ERROR");
    }

    #[test]
    fn receipts_are_bounded_create_new_and_never_overwrite() {
        let path = std::env::temp_dir().join(format!(
            "narwhal-dialog-receipt-test-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(write_receipt(&path, "too large", 1).is_err());
        assert!(!path.exists());
        write_receipt(&path, "{}\n", READY_LIMIT).unwrap();
        assert!(write_receipt(&path, "replacement", RESULT_LIMIT).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}\n");
        assert_eq!(OUTPUT_LIMIT, 512 * 1024);
        std::fs::remove_file(path).unwrap();
    }
}
