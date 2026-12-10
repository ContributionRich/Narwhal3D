use super::*;

fn pair(description: &str, glob: &str) -> NarwhalFilterPairV1 {
    NarwhalFilterPairV1 {
        struct_size: size_of::<NarwhalFilterPairV1>() as u32,
        abi_version: ABI_VERSION,
        description: NarwhalUtf8Slice {
            data: description.as_ptr(),
            length: description.len(),
        },
        glob: NarwhalUtf8Slice {
            data: glob.as_ptr(),
            length: glob.len(),
        },
    }
}

fn assert_block(pairs: &[NarwhalFilterPairV1], expected: &str) {
    // SAFETY: Each test keeps the records and referenced string literals alive.
    let actual = unsafe { build_filter_block(pairs.as_ptr(), pairs.len()) }.unwrap();
    assert_eq!(actual, expected.encode_utf16().collect::<Vec<_>>());
}

#[test]
fn picture_actual_glob_is_exact_win32_alternatives() {
    assert_block(
        &[pair(
            "Images and PDF (PNG, JPEG, PDF)",
            "*.png *.jpg *.jpeg *.pdf *.PDF",
        )],
        "Images and PDF (PNG, JPEG, PDF)\0*.png;*.jpg;*.jpeg;*.pdf;*.PDF\0\0",
    );
}

#[test]
fn open_supported_native_and_3dm_filters_are_exact_utf16() {
    // Open currently includes .narwhal twice (native plus FORMATS); preserve input order.
    assert_block(&[
        pair("Supported files", "*.narwhal *.narwhal *.3dm *.step *.stp *.dxf *.svg *.cdr *.pdf *.ai *.obj *.stl"),
        pair("Narwhal 3D Projects", "*.narwhal"), pair("3DM Interchange", "*.3dm"),
    ], "Supported files\0*.narwhal;*.narwhal;*.3dm;*.step;*.stp;*.dxf;*.svg;*.cdr;*.pdf;*.ai;*.obj;*.stl\0Narwhal 3D Projects\0*.narwhal\x003DM Interchange\0*.3dm\0\0");
}

#[test]
fn import_actual_filters_are_independently_exact_utf16() {
    assert_block(&[
        pair("All supported", "*.narwhal *.NARWHAL *.3dm *.step *.stp *.dxf *.svg *.cdr *.pdf *.ai *.obj *.stl"),
        pair("Native projects", "*.narwhal *.NARWHAL"), pair("3D model", "*.3dm"),
        pair("CorelDRAW", "*.cdr"), pair("STEP", "*.step *.stp"), pair("AutoCAD DXF", "*.dxf"),
        pair("SVG", "*.svg"), pair("PDF / Adobe Illustrator", "*.pdf *.ai"),
        pair("Wavefront OBJ", "*.obj"), pair("STL", "*.stl"),
    ], "All supported\0*.narwhal;*.NARWHAL;*.3dm;*.step;*.stp;*.dxf;*.svg;*.cdr;*.pdf;*.ai;*.obj;*.stl\0Native projects\0*.narwhal;*.NARWHAL\x003D model\0*.3dm\0CorelDRAW\0*.cdr\0STEP\0*.step;*.stp\0AutoCAD DXF\0*.dxf\0SVG\0*.svg\0PDF / Adobe Illustrator\0*.pdf;*.ai\0Wavefront OBJ\0*.obj\0STL\0*.stl\0\0");
}

#[test]
fn mixed_ascii_separators_preserve_unicode_descriptions_and_patterns() {
    assert_block(
        &[pair(
            "図面 🐋 (*.PDF / *.é)",
            " ;\t*.PDF;;\r\n*.é\x0b*.図面\x0c; ",
        )],
        "図面 🐋 (*.PDF / *.é)\0*.PDF;*.é;*.図面\0\0",
    );
    // Non-ASCII whitespace is not a delimiter; patterns are not case-folded.
    assert_block(
        &[pair("Native", "*.narwhal"), pair("Unicode", "*.図\u{a0}面")],
        "Native\0*.narwhal\0Unicode\0*.図\u{a0}面\0\0",
    );
}

#[test]
fn normalized_empty_patterns_nuls_and_original_input_bounds_are_rejected() {
    for glob in ["", " ; ;\t\r\n", "*.png\0*.jpg"] {
        let pairs = [pair("Files", glob)];
        // SAFETY: Records and input data remain live.
        assert_eq!(
            unsafe { build_filter_block(pairs.as_ptr(), 1) },
            Err(AbiError(if glob.contains('\0') {
                ERROR_EMBEDDED_NUL
            } else {
                ERROR_INVALID_ARGUMENT
            }))
        );
    }
    let oversized = " ".repeat(MAX_FILTER_FIELD_BYTES + 1);
    let pairs = [pair("Files", &oversized)];
    // SAFETY: Records and input data remain live.
    assert_eq!(
        unsafe { build_filter_block(pairs.as_ptr(), 1) },
        Err(AbiError(ERROR_LIMIT_EXCEEDED))
    );
    let description = "図".repeat(MAX_FILTER_FIELD_BYTES / 3);
    let pairs = vec![pair(&description, "*.narwhal"); MAX_FILTERS];
    // SAFETY: Records and input data remain live.
    assert_eq!(
        unsafe { build_filter_block(pairs.as_ptr(), pairs.len()) },
        Err(AbiError(ERROR_LIMIT_EXCEEDED))
    );
}

/// Source-text matchers must not depend on checkout line endings (Windows CRLF).
fn win32_producer_contract_holds(source: &str) -> bool {
    let source = source.replace("\r\n", "\n");
    let Some(producer) = source
        .split("pub(super) fn show_file_dialog(")
        .nth(1)
        .and_then(|rest| rest.split("pub(super) fn show_message_box(").next())
    else {
        return false;
    };
    [
        "dialog_start::buffers(",
        "std::path::Path::new(start_path).is_dir()",
        "file: file.as_mut_ptr()",
        "start_path.as_ptr()",
        "let default_extension = default_extension::from_filters(kind, filters)",
        "default_extension: default_extension",
        ".map_or(ptr::null(), |extension| extension.as_ptr())",
        "OFN_FILEMUSTEXIST\n                } else {\n                    OFN_OVERWRITEPROMPT | OFN_NOREADONLYRETURN",
        "common_dialog_status(false, error)",
        "GetSaveFileNameW(&mut value)",
    ]
    .iter()
    .all(|needle| producer.contains(needle))
}

#[test]
fn win32_producer_contract_survives_crlf_checkout() {
    let crlf = include_str!("lib.rs")
        .replace("\r\n", "\n")
        .replace('\n', "\r\n");
    assert!(crlf.contains("\r\n"));
    assert!(win32_producer_contract_holds(&crlf));
}

#[test]
fn win32_producer_uses_seeded_buffers_and_keeps_dialog_contract() {
    let source = include_str!("lib.rs").replace("\r\n", "\n");
    let producer = source
        .split("pub(super) fn show_file_dialog(")
        .nth(1)
        .unwrap()
        .split("pub(super) fn show_message_box(")
        .next()
        .unwrap();
    assert!(producer.contains("dialog_start::buffers("));
    assert!(producer.contains("std::path::Path::new(start_path).is_dir()"));
    assert!(producer.contains("file: file.as_mut_ptr()"));
    assert!(producer.contains("start_path.as_ptr()"));
    assert!(
        producer.contains("let default_extension = default_extension::from_filters(kind, filters)")
    );
    assert!(producer.contains("default_extension: default_extension"));
    assert!(producer.contains(".map_or(ptr::null(), |extension| extension.as_ptr())"));
    assert!(producer.contains("OFN_FILEMUSTEXIST\n                } else {\n                    OFN_OVERWRITEPROMPT | OFN_NOREADONLYRETURN"));
    assert!(producer.contains("common_dialog_status(false, error)"));
    assert!(producer.contains("GetSaveFileNameW(&mut value)"));
}

#[test]
fn save_native_project_is_first_filter_without_rewriting_extensions() {
    assert_block(
        &[
            pair("Narwhal 3D Projects", "*.narwhal"),
            pair("3DM Models", "*.3dm"),
        ],
        "Narwhal 3D Projects\0*.narwhal\x003DM Models\0*.3dm\0\0",
    );
}
