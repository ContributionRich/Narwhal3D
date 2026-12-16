// SPDX-License-Identifier: GPL-3.0-or-later

//! Custom unit fields in `.3dm` archives (#484).
//!
//! The fixtures spell out the record `ON_3dmUnitsAndTolerances::Write` produces byte by byte,
//! without using the code under test. `support/opennurbs_preview_probe.cpp units` reads the
//! rewritten files with openNURBS itself.

use narwhal_document_core::run;
use narwhal_document_core::zlib::crc32;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "narwhal-custom-units-test-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self, bytes: &[u8]) -> PathBuf {
        let path = self.0.join("document.3dm");
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn header(wide: bool, tcode: u32, value: u64) -> Vec<u8> {
    let mut bytes = tcode.to_le_bytes().to_vec();
    if wide {
        bytes.extend_from_slice(&value.to_le_bytes());
    } else {
        bytes.extend_from_slice(&(value as u32).to_le_bytes());
    }
    bytes
}

/// The units record: version, unit, 0.01 / 1 degree / 0.01 tolerances, decimal display with
/// three places, then (version 102) the scale and the counted UTF-16 name.
fn units_content(version: i32, unit: u32, scale: f64, name: &[u16]) -> Vec<u8> {
    let mut data = version.to_le_bytes().to_vec();
    data.extend_from_slice(&unit.to_le_bytes());
    for tolerance in [0.01_f64, 0.017_453_292_519_943_295, 0.01] {
        data.extend_from_slice(&tolerance.to_le_bytes());
    }
    data.extend_from_slice(&0_u32.to_le_bytes());
    data.extend_from_slice(&3_u32.to_le_bytes());
    if version >= 102 {
        data.extend_from_slice(&scale.to_le_bytes());
        data.extend_from_slice(&(name.len() as u32).to_le_bytes());
        for unit in name {
            data.extend_from_slice(&unit.to_le_bytes());
        }
    }
    data
}

fn archive_with(wide: bool, content: &[u8], checksum: u32) -> Vec<u8> {
    let mut settings = header(wide, 0x2000_8034, 11); // an unrelated record before it
    settings.extend_from_slice(b"first bytes");
    settings.extend(header(wide, 0x2000_8031, content.len() as u64 + 4));
    settings.extend_from_slice(content);
    settings.extend_from_slice(&checksum.to_le_bytes());
    settings.extend(header(wide, 0x2000_8032, 10)); // and one after it
    settings.extend_from_slice(b"last bytes");
    settings.extend(header(wide, 0xFFFF_FFFF, 0));
    let mut archive =
        format!("3D Geometry File Format {:>8}", if wide { 80 } else { 4 }).into_bytes();
    archive.extend(header(wide, 0x1000_0014, 10));
    archive.extend_from_slice(b"properties");
    archive.extend(header(wide, 0x1000_0015, settings.len() as u64));
    archive.extend(settings);
    archive.extend(header(wide, 0x1000_0013, 13));
    archive.extend_from_slice(b"object table.");
    let field = if wide { 8 } else { 4 };
    let total = archive.len() as u64 + 4 + 2 * field;
    archive.extend(header(wide, 0x0000_7FFF, field));
    archive.extend_from_slice(&total.to_le_bytes()[..field as usize]);
    archive
}

fn archive(wide: bool, content: &[u8]) -> Vec<u8> {
    archive_with(wide, content, crc32(content))
}

fn utf16z(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

fn cli(args: &[&str]) -> (i32, String, String) {
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let code = run(args.iter().map(OsString::from), &mut stdout, &mut stderr);
    (
        code,
        String::from_utf8(stdout).unwrap().trim_end().into(),
        String::from_utf8(stderr).unwrap(),
    )
}

fn read(path: &Path, metadata: bool) -> String {
    let path = path.to_str().unwrap();
    let args = ["read-units", path, "metadata"];
    let (code, out, err) = cli(&args[..if metadata { 3 } else { 2 }]);
    assert_eq!((code, err.as_str()), (0, ""));
    out
}

/// What rhino3dm saves (MEASURED): custom units with a placeholder name and the default scale.
fn rhino3dm_custom(wide: bool) -> Vec<u8> {
    archive(wide, &units_content(102, 11, 1.0, &utf16z("custom units")))
}

#[test]
fn writes_exactly_the_fields_opennurbs_writes() {
    let scratch = Scratch::new();
    for wide in [true, false] {
        for (text, meters, name) in [
            ("201.168", 201.168, "furlongs"),
            ("1e-10", 1e-10, "\u{e5}ngstr\u{f6}m \u{1d11e}"),
        ] {
            let path = scratch.file(&rhino3dm_custom(wide));
            let (code, out, err) = cli(&["write-units", path.to_str().unwrap(), text, name]);
            assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""));
            let expected = archive(wide, &units_content(102, 11, meters, &utf16z(name)));
            assert_eq!(fs::read(&path).unwrap(), expected, "{name}, wide {wide}");
        }
        // No name: openNURBS stores a zero count and no terminator.
        let path = scratch.file(&archive(
            wide,
            &units_content(102, 11, 2.0, &utf16z("rods")),
        ));
        assert_eq!(
            cli(&["write-units", path.to_str().unwrap(), "0.5", ""]).0,
            0
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            archive(wide, &units_content(102, 11, 0.5, &[]))
        );
    }
    let left: Vec<_> = fs::read_dir(&scratch.0).unwrap().collect();
    assert_eq!(left.len(), 1, "no temporary file is left behind");
}

#[test]
fn keeps_fields_a_newer_writer_appended() {
    let scratch = Scratch::new();
    let with_tail = |scale, name: &[u16]| {
        let mut content = units_content(103, 11, scale, name);
        content.extend_from_slice(b"newer fields");
        archive(true, &content)
    };
    let path = scratch.file(&with_tail(1.0, &[]));
    assert_eq!(
        cli(&["write-units", path.to_str().unwrap(), "201.168", "furlongs"]).0,
        0
    );
    assert_eq!(
        fs::read(&path).unwrap(),
        with_tail(201.168, &utf16z("furlongs"))
    );
}

#[test]
fn reads_the_unit_another_application_stored() {
    let scratch = Scratch::new();
    let path = scratch.file(&archive(
        true,
        &units_content(102, 11, 201.168, &utf16z("furlongs")),
    ));
    for metadata in [false, true] {
        assert_eq!(
            read(&path, metadata),
            r#"{"meters_per_unit": 2.01168e2, "name": "furlongs"}"#
        );
    }
    // Any name survives as ASCII JSON, whatever the console code page.
    let path = scratch.file(&archive(
        true,
        &units_content(102, 11, 0.25, &utf16z("\"\u{e5}\\\t\u{1d11e}")),
    ));
    assert_eq!(
        read(&path, true),
        r#"{"meters_per_unit": 2.5e-1, "name": "\u0022\u00e5\u005c\u0009\ud834\udd1e"}"#
    );
}

#[test]
fn default_fields_never_replace_stored_metadata() {
    let scratch = Scratch::new();
    // Saved by Narwhal before it wrote the fields: the metadata is the only true scale.
    let path = scratch.file(&rhino3dm_custom(true));
    assert_eq!(read(&path, true), "null");
    // With no metadata the file itself says one metre per unit.
    assert_eq!(
        read(&path, false),
        r#"{"meters_per_unit": 1e0, "name": ""}"#
    );
    // An empty name says the same.
    let path = scratch.file(&archive(true, &units_content(102, 11, 1.0, &[])));
    assert_eq!(read(&path, true), "null");
    // A scale somebody set counts, but the placeholder is still not a name.
    let path = scratch.file(&archive(
        true,
        &units_content(102, 11, 0.5, &utf16z("custom units")),
    ));
    assert_eq!(
        read(&path, true),
        r#"{"meters_per_unit": 5e-1, "name": ""}"#
    );
    // A name makes one metre per unit a deliberate choice.
    let path = scratch.file(&archive(
        true,
        &units_content(102, 11, 1.0, &utf16z("strides")),
    ));
    assert_eq!(
        read(&path, true),
        r#"{"meters_per_unit": 1e0, "name": "strides"}"#
    );
    // Fixed units, records from before the custom fields, and unusable scales say nothing.
    for content in [
        units_content(102, 2, 0.001, &[]),
        units_content(101, 11, 0.0, &[]),
        units_content(102, 11, 0.0, &utf16z("nothing")),
        units_content(102, 11, f64::NAN, &utf16z("nothing")),
    ] {
        assert_eq!(read(&scratch.file(&archive(true, &content)), false), "null");
    }
}

#[test]
fn refusals_leave_the_file_untouched() {
    let scratch = Scratch::new();
    let custom = rhino3dm_custom(true);
    let good = units_content(102, 11, 1.0, &[]);
    let mut wrong_length = custom.clone();
    let last = wrong_length.len() - 8;
    wrong_length[last] ^= 1;
    for (bytes, meters, name, reason) in [
        (custom.clone(), "0", "x", "positive and finite"),
        (custom.clone(), "-2", "x", "positive and finite"),
        (custom.clone(), "NaN", "x", "positive and finite"),
        (custom.clone(), "inf", "x", "positive and finite"),
        (custom.clone(), "two", "x", "numeric scale"),
        (custom.clone(), "2", "a\0b", "not storable"),
        (
            archive(true, &units_content(102, 2, 0.001, &[])),
            "2",
            "x",
            "not in custom units",
        ),
        (
            archive(true, &units_content(101, 11, 0.0, &[])),
            "2",
            "x",
            "not in custom units",
        ),
        (
            archive_with(true, &good, crc32(&good) ^ 1),
            "2",
            "x",
            "checksum",
        ),
        (
            archive(true, &good[..good.len() - 2]),
            "2",
            "x",
            "truncated",
        ),
        (wrong_length, "2", "x", "end mark"),
        (custom[..custom.len() - 30].to_vec(), "2", "x", "parent"),
        (
            b"not a 3dm file, but long enough to have a header".to_vec(),
            "2",
            "x",
            "3dm archive",
        ),
    ] {
        let path = scratch.file(&bytes);
        let (code, out, err) = cli(&["write-units", path.to_str().unwrap(), meters, name]);
        assert_eq!((code, out.as_str()), (1, ""), "{reason}");
        assert!(err.contains(reason), "{reason}: {err}");
        assert_eq!(fs::read(&path).unwrap(), bytes, "{reason}");
    }
    assert!(cli(&["--capabilities"])
        .1
        .lines()
        .any(|line| line == "custom-units-v1"));
}
