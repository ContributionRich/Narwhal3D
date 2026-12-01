//! Lexical Windows paths, independent of the host running unit tests.
use super::{wide_nul, AbiError, DIALOG_SAVE, ERROR_LIMIT_EXCEEDED};

pub(super) const FILE_BUFFER_UNITS: usize = 32_768;

fn split_start(kind: u32, start: &str, is_directory: bool) -> (&str, &str) {
    let separators = ['\\', '/'];
    let unc_tail = if start
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("\\\\?\\UNC\\"))
    {
        Some(&start[8..])
    } else if start.starts_with("\\\\") || start.starts_with("//") {
        Some(&start[2..])
    } else {
        None
    };
    let unc_root = unc_tail.is_some_and(|tail| {
        tail.split(separators)
            .filter(|part| !part.is_empty())
            .count()
            <= 2
    });
    if kind != DIALOG_SAVE
        || is_directory
        || start.is_empty()
        || start.ends_with(separators)
        || matches!(start, "." | "..")
        || unc_root
    {
        return (start, "");
    }
    if let Some(index) = start.rfind(separators) {
        // Keep the separator on rooted and drive-root paths: C:\ is not C:.
        let extended_drive_root =
            index == 6 && start.starts_with("\\\\?\\") && start.as_bytes()[5] == b':';
        let end =
            if index == 0 || (index == 2 && start.as_bytes()[1] == b':') || extended_drive_root {
                index + 1
            } else {
                index
            };
        (&start[..end], &start[index + 1..])
    } else if start.as_bytes().get(1) == Some(&b':') && start.as_bytes()[0].is_ascii_alphabetic() {
        (&start[..2], &start[2..])
    } else {
        ("", start)
    }
}

pub(super) fn buffers(
    kind: u32,
    start: &str,
    is_directory: bool,
) -> Result<(Vec<u16>, Vec<u16>), AbiError> {
    let (directory, proposed_name) = split_start(kind, start, is_directory);
    let name = wide_nul(proposed_name);
    if name.len() > FILE_BUFFER_UNITS {
        return Err(AbiError(ERROR_LIMIT_EXCEEDED));
    }
    let mut file = vec![0; FILE_BUFFER_UNITS];
    file[..name.len()].copy_from_slice(&name);
    Ok((wide_nul(directory), file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DIALOG_OPEN;

    fn assert_start(kind: u32, input: &str, is_directory: bool, directory: &str, name: &str) {
        let (actual_dir, actual_file) = buffers(kind, input, is_directory).unwrap();
        let expected_dir: Vec<u16> = directory.encode_utf16().chain([0]).collect();
        let expected_name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        assert_eq!(actual_dir, expected_dir, "{input}");
        assert_eq!(
            &actual_file[..expected_name.len()],
            expected_name,
            "{input}"
        );
        assert!(actual_file[expected_name.len()..]
            .iter()
            .all(|unit| *unit == 0));
        assert_eq!(actual_file.len(), FILE_BUFFER_UNITS);
    }

    #[test]
    fn save_seeds_native_project_and_preserves_typed_extensions_and_unicode() {
        assert_start(
            DIALOG_SAVE,
            r"C:\Users\Nathaniel\Untitled.narwhal",
            false,
            r"C:\Users\Nathaniel",
            "Untitled.narwhal",
        );
        assert_start(
            DIALOG_SAVE,
            r"C:\設計 🐋\図面.NARWHAL",
            false,
            r"C:\設計 🐋",
            "図面.NARWHAL",
        );
        assert_start(
            DIALOG_SAVE,
            r"C:\設計\部品.3DM",
            false,
            r"C:\設計",
            "部品.3DM",
        );
        assert_start(
            DIALOG_SAVE,
            "Untitled.narwhal",
            false,
            "",
            "Untitled.narwhal",
        );
        assert_start(DIALOG_SAVE, "typed.other", false, "", "typed.other");
        assert_start(DIALOG_SAVE, "typed", false, "", "typed");
    }

    #[test]
    fn windows_roots_unc_relative_and_forward_slashes_are_not_unix_paths() {
        for (input, directory, name) in [
            (r"C:\Untitled.narwhal", r"C:\", "Untitled.narwhal"),
            (r"\\?\C:\part.narwhal", r"\\?\C:\", "part.narwhal"),
            (r"\\?\UNC\server\share", r"\\?\UNC\server\share", ""),
            (
                r"\\?\UNC\server\share\part.narwhal",
                r"\\?\UNC\server\share",
                "part.narwhal",
            ),
            (r"\part.narwhal", r"\", "part.narwhal"),
            (r"C:part.narwhal", "C:", "part.narwhal"),
            (r"C:", "C:", ""),
            (
                r"\\server\share\部品.narwhal",
                r"\\server\share",
                "部品.narwhal",
            ),
            (r"\\server\share", r"\\server\share", ""),
            (r"\\?\C:\設計\part.narwhal", r"\\?\C:\設計", "part.narwhal"),
            ("C:/design/part.narwhal", "C:/design", "part.narwhal"),
            (r"relative\part.narwhal", "relative", "part.narwhal"),
        ] {
            assert_start(DIALOG_SAVE, input, false, directory, name);
        }
    }

    #[test]
    fn existing_directories_including_dots_stay_directories_without_host_fs_probes() {
        for directory in [
            r"C:\design.v2",
            r"C:\design.narwhal",
            "relative.dir",
            r"\\server\share\v1.2",
        ] {
            assert_start(DIALOG_SAVE, directory, true, directory, "");
        }
        for directory in ["", ".", "..", "C:\\design.v2\\", "C:/design.v2/"] {
            assert_start(DIALOG_SAVE, directory, false, directory, "");
        }
        assert_start(DIALOG_OPEN, r"C:\design.v2", false, r"C:\design.v2", "");
    }

    #[test]
    fn proposed_filename_is_bounded_in_utf16_including_terminator() {
        assert!(buffers(DIALOG_SAVE, &"x".repeat(FILE_BUFFER_UNITS - 1), false).is_ok());
        assert_eq!(
            buffers(DIALOG_SAVE, &"x".repeat(FILE_BUFFER_UNITS), false),
            Err(AbiError(ERROR_LIMIT_EXCEEDED))
        );
        assert_eq!(
            buffers(DIALOG_SAVE, &"🐋".repeat(FILE_BUFFER_UNITS / 2), false),
            Err(AbiError(ERROR_LIMIT_EXCEEDED))
        );
    }
}
