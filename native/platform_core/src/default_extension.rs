//! Conservative initial Save default; Win32 owns completion and type-change handling.
use super::{wide_nul, DIALOG_SAVE, MAX_FILTER_FIELD_BYTES, MAX_FILTER_UTF16_UNITS};

const MAX_EXTENSION_UTF16_UNITS: usize = MAX_FILTER_FIELD_BYTES;

pub(super) fn from_filters(kind: u32, filters: &[u16]) -> Option<Vec<u16>> {
    if kind != DIALOG_SAVE || filters.len() > MAX_FILTER_UTF16_UNITS {
        return None;
    }
    // The initial filter index is 1. Never search later filters for a convenient default.
    let description_end = filters.iter().position(|unit| *unit == 0)?;
    if description_end == 0 {
        return None;
    }
    let patterns = &filters[description_end + 1..];
    let pattern_end = patterns.iter().position(|unit| *unit == 0)?;
    if pattern_end > MAX_FILTER_FIELD_BYTES {
        return None;
    }
    let pattern = String::from_utf16(&patterns[..pattern_end]).ok()?;
    let extension = pattern.strip_prefix("*.")?;
    // Only a single concrete extension, not a wildcard, multi-pattern, path or suffix chain.
    if extension.is_empty()
        || extension
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || "*.?;<>:\"/\\|[]{}".contains(ch))
    {
        return None;
    }
    let extension = wide_nul(extension);
    (extension.len() <= MAX_EXTENSION_UTF16_UNITS).then_some(extension)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DIALOG_OPEN;

    fn block(pattern: &str) -> Vec<u16> {
        format!("First filter\0{pattern}\0Second filter\0*.3dm\0\0")
            .encode_utf16()
            .collect()
    }

    #[test]
    fn save_initial_concrete_extension_is_exact_bounded_utf16() {
        for (pattern, expected) in [
            ("*.narwhal", "narwhal\0"),
            ("*.3dm", "3dm\0"),
            ("*.png", "png\0"),
            ("*.NARWHAL", "NARWHAL\0"),
            ("*.図面🐋", "図面🐋\0"),
            ("*.e\u{301}", "e\u{301}\0"),
        ] {
            assert_eq!(
                from_filters(DIALOG_SAVE, &block(pattern)),
                Some(expected.encode_utf16().collect()),
                "{pattern}"
            );
            assert_eq!(from_filters(DIALOG_OPEN, &block(pattern)), None);
        }
    }

    #[test]
    fn ambiguous_wildcard_and_invalid_patterns_have_no_default_or_later_filter_fallback() {
        for pattern in [
            "",
            "*",
            "*.*",
            "*.",
            "*.narwhal;*.3dm",
            "*.png *.jpg",
            "*.p?g",
            "*.nar*",
            "report.narwhal",
            "*.tar.gz",
            "*..narwhal",
            "*.a/b",
            "*.a\\b",
            "*.a:b",
            "*.a\"b",
            "*.a<b",
            "*.a>b",
            "*.a|b",
            "*.[ab]",
            "*.{ab}",
            "*.a\t",
            "*.a\x0b",
            "*.a\u{a0}",
        ] {
            assert_eq!(
                from_filters(DIALOG_SAVE, &block(pattern)),
                None,
                "{pattern}"
            );
        }
        assert_eq!(from_filters(DIALOG_SAVE, &[]), None);
        assert_eq!(
            from_filters(
                DIALOG_SAVE,
                &"Description without terminator"
                    .encode_utf16()
                    .collect::<Vec<_>>()
            ),
            None
        );
        assert_eq!(
            from_filters(
                DIALOG_SAVE,
                &"\0*.narwhal\0\0".encode_utf16().collect::<Vec<_>>()
            ),
            None
        );
        let malformed = [b'F' as u16, 0, b'*' as u16, b'.' as u16, 0xd800, 0, 0];
        assert_eq!(from_filters(DIALOG_SAVE, &malformed), None);
        assert_eq!(
            from_filters(
                DIALOG_SAVE,
                &block(&format!("*.{}", "x".repeat(MAX_FILTER_FIELD_BYTES)))
            ),
            None
        );
        assert_eq!(
            from_filters(DIALOG_SAVE, &vec![1; MAX_FILTER_UTF16_UNITS + 1]),
            None
        );
    }

    #[test]
    fn validated_filter_block_drives_default_without_changing_unicode_or_multiple_patterns() {
        use crate::{build_filter_block, NarwhalFilterPairV1, NarwhalUtf8Slice, ABI_VERSION};
        for (glob, expected) in [
            (" ; *.narwhal ; ", Some("narwhal\0")),
            ("*.png *.jpg", None),
        ] {
            let filters = [NarwhalFilterPairV1 {
                struct_size: std::mem::size_of::<NarwhalFilterPairV1>() as u32,
                abi_version: ABI_VERSION,
                description: NarwhalUtf8Slice {
                    data: b"Files".as_ptr(),
                    length: 5,
                },
                glob: NarwhalUtf8Slice {
                    data: glob.as_ptr(),
                    length: glob.len(),
                },
            }];
            // SAFETY: The record and referenced data remain live for this call.
            let block = unsafe { build_filter_block(filters.as_ptr(), 1) }.unwrap();
            assert_eq!(
                from_filters(DIALOG_SAVE, &block),
                expected.map(|text| text.encode_utf16().collect())
            );
        }
    }
}
