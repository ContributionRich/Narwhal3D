// SPDX-License-Identifier: GPL-3.0-or-later

//! File previews for `.3dm` archives and `.narwhal` projects.
//!
//! The reference previews are records the openNURBS writer itself produced (`support`).

mod support;

use narwhal_document_core::container::pack;
use narwhal_document_core::png::{self, Rgba};
use narwhal_document_core::preview::{embed_preview, fit, read_preview, PREVIEW_SIDE};
use narwhal_document_core::run;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);
use support::{archive, reference_archive, reference_pixel, OPENNURBS_RECORD_4X3};

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "narwhal-file-preview-test-{}-{label}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn gradient(width: u32, height: u32) -> Rgba {
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            pixels.extend_from_slice(&[(x * 3) as u8, (y * 5) as u8, ((x + y) * 2) as u8, 255]);
        }
    }
    Rgba::new(width, height, pixels).unwrap()
}

fn cli(args: &[&str]) -> (i32, String) {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run(args.iter().map(OsString::from), &mut stdout, &mut stderr);
    (
        code,
        String::from_utf8_lossy(&stdout).into_owned() + &String::from_utf8_lossy(&stderr),
    )
}

#[test]
fn reads_the_previews_the_opennurbs_writer_stored() {
    let scratch = Scratch::new("reference");
    for (name, bytes, (width, height)) in [
        ("zlib.3dm", reference_archive(), (12, 8)),
        ("stored.3dm", archive(80, &[OPENNURBS_RECORD_4X3]), (4, 3)),
    ] {
        let image = read_preview(&scratch.file(name, &bytes)).unwrap().unwrap();
        assert_eq!((image.width, image.height), (width, height), "{name}");
        for y in 0..height {
            for x in 0..width {
                let at = ((y * width + x) * 4) as usize;
                assert_eq!(
                    image.pixels[at..at + 4],
                    reference_pixel(x, y),
                    "{name} {x},{y}"
                );
            }
        }
    }
}

fn archive_without_preview(version: u32) -> Vec<u8> {
    archive(version, &[])
}

#[test]
fn a_valid_archive_without_a_preview_reports_none() {
    let scratch = Scratch::new("none");
    for version in [4, 80] {
        let path = scratch.file(
            &format!("v{version}.3dm"),
            &archive_without_preview(version),
        );
        assert_eq!(read_preview(&path).unwrap(), None, "version {version}");
    }
}

#[test]
fn embedding_adds_or_replaces_the_preview_and_keeps_every_other_byte() {
    let scratch = Scratch::new("embed");
    let source = gradient(40, 30);
    for (name, original) in [
        ("v80.3dm", archive_without_preview(80)),
        ("v4.3dm", archive_without_preview(4)),
        ("reference.3dm", reference_archive()),
    ] {
        let path = scratch.file(name, &original);
        embed_preview(&path, &source).unwrap();
        let first = fs::read(&path).unwrap();
        assert_eq!(read_preview(&path).unwrap().unwrap(), source, "{name}");
        // Re-embedding replaces, never accumulates.
        embed_preview(&path, &source).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            first,
            "{name}: second embed changed bytes"
        );
        // Bytes outside the properties table and the end mark are untouched.
        let wide = name != "v4.3dm";
        let field = if wide { 8 } else { 4 };
        let table = original
            .windows(4)
            .position(|window| window == 0x1000_0014u32.to_le_bytes())
            .unwrap();
        let mut declared = [0u8; 8];
        declared[..field].copy_from_slice(&original[table + 4..table + 4 + field]);
        let table_end = table + 4 + field + u64::from_le_bytes(declared) as usize;
        let end_mark = 4 + 2 * field;
        assert!(
            first.len() > original.len() + 40,
            "{name}: preview record must be stored"
        );
        assert_eq!(first[..table], original[..table], "{name}: prefix");
        let between = &original[table_end..original.len() - end_mark];
        let rewritten_between =
            &first[first.len() - end_mark - between.len()..first.len() - end_mark];
        assert_eq!(
            rewritten_between, between,
            "{name}: tables after properties"
        );
        let mut stored = [0u8; 8];
        stored[..field].copy_from_slice(&first[first.len() - field..]);
        assert_eq!(
            u64::from_le_bytes(stored),
            first.len() as u64,
            "{name}: end mark"
        );
        if name == "reference.3dm" {
            // Writer order: the preview record precedes the application record.
            let find = |tcode: u32| first.windows(4).position(|w| w == tcode.to_le_bytes());
            assert!(find(0x2000_8025).unwrap() < find(0x2000_8024).unwrap());
        }
    }
}

fn noise(width: u32, height: u32) -> Rgba {
    let mut state = 0x9E37_79B9u32;
    let mut pixels = Vec::new();
    for _ in 0..width * height {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        pixels.extend_from_slice(&[state as u8, (state >> 8) as u8, (state >> 16) as u8, 255]);
    }
    Rgba::new(width, height, pixels).unwrap()
}

#[test]
fn incompressible_previews_are_stored_uncompressed_and_still_read() {
    let scratch = Scratch::new("stored");
    let path = scratch.file("noise.3dm", &archive_without_preview(80));
    embed_preview(&path, &noise(50, 40)).unwrap();
    assert_eq!(read_preview(&path).unwrap().unwrap(), noise(50, 40));
    let bytes = fs::read(&path).unwrap();
    let record = bytes
        .windows(4)
        .position(|window| window == 0x2000_8025u32.to_le_bytes())
        .unwrap();
    assert_eq!(bytes[record + 12 + 48], 0, "method 0: stored");
}

#[test]
fn large_captures_are_stored_at_the_preview_size() {
    let scratch = Scratch::new("fit");
    let path = scratch.file("big.3dm", &archive_without_preview(80));
    embed_preview(&path, &gradient(1000, 500)).unwrap();
    let stored = read_preview(&path).unwrap().unwrap();
    assert_eq!(
        (stored.width, stored.height),
        (PREVIEW_SIDE, PREVIEW_SIDE / 2)
    );
    assert_eq!(
        fit(&gradient(10, 10), PREVIEW_SIDE),
        gradient(10, 10),
        "never enlarges"
    );
}

#[test]
fn reads_the_preview_of_a_narwhal_project_document() {
    let scratch = Scratch::new("project");
    let staging = scratch.0.join("staging");
    fs::create_dir_all(staging.join("masters")).unwrap();
    fs::write(staging.join("manifest.json"), b"{}").unwrap();
    fs::write(staging.join("document.3dm"), reference_archive()).unwrap();
    fs::write(
        staging.join("masters/00000000-0000-0000-0000-000000000001.brep"),
        b"m",
    )
    .unwrap();
    let project = scratch.0.join("model.narwhal");
    pack(&staging, &project).unwrap();
    let image = read_preview(&project).unwrap().unwrap();
    assert_eq!((image.width, image.height), (12, 8));
    assert_eq!(image.pixels[4 * 13..4 * 14], reference_pixel(1, 1));
}

fn project(scratch: &Scratch, document: &[u8]) -> PathBuf {
    let staging = scratch.0.join("staging");
    fs::create_dir_all(staging.join("masters")).unwrap();
    fs::write(staging.join("manifest.json"), b"{\"kept\": true}").unwrap();
    fs::write(staging.join("document.3dm"), document).unwrap();
    for n in 1..4 {
        let name = format!("masters/00000000-0000-0000-0000-00000000000{n}.brep");
        fs::write(staging.join(name), vec![n as u8; 70_000 * n]).unwrap();
    }
    let path = scratch.0.join("model.narwhal");
    pack(&staging, &path).unwrap();
    path
}

fn prepare(document: &Path, image: &Path, output: &Path) -> (i32, String) {
    cli(&[
        "prepare-preview",
        document.to_str().unwrap(),
        image.to_str().unwrap(),
        "capture",
        output.to_str().unwrap(),
    ])
}

#[test]
fn prepare_writes_a_complete_sibling_and_never_touches_the_saved_file() {
    let scratch = Scratch::new("prepare");
    let picture = scratch.file("picture.png", &png::encode(&gradient(64, 48)));
    let bare = archive_without_preview(80);
    let archive = scratch.file("saved.3dm", &bare);
    for (index, document) in [archive, project(&scratch, &bare)].iter().enumerate() {
        let saved = fs::read(document).unwrap();
        let output = scratch.0.join(format!("prepared-{index}"));
        let (code, text) = prepare(document, &picture, &output);
        assert_eq!(code, 0, "{text}");
        assert_eq!(fs::read(document).unwrap(), saved, "the saved file changed");
        assert_eq!(read_preview(document).unwrap(), None);
        assert_eq!(read_preview(&output).unwrap().unwrap(), gradient(64, 48));
        // A prepared file is never written over: not by us, not by a second writer.
        let prepared = fs::read(&output).unwrap();
        assert_ne!(prepare(document, &picture, &output).0, 0);
        assert_eq!(fs::read(&output).unwrap(), prepared);
    }
    // The same archive bytes `embed-preview` would have written.
    let embedded = scratch.file("embedded.3dm", &bare);
    embed_preview(&embedded, &gradient(64, 48)).unwrap();
    assert_eq!(
        fs::read(scratch.0.join("prepared-0")).unwrap(),
        fs::read(&embedded).unwrap()
    );
    // The project: what `pack` writes for the same members (and so what `unpack` admits).
    let staging = scratch.0.join("staging");
    fs::copy(&embedded, staging.join("document.3dm")).unwrap();
    let packed = scratch.0.join("packed.narwhal");
    pack(&staging, &packed).unwrap();
    assert_eq!(
        fs::read(scratch.0.join("prepared-1")).unwrap(),
        fs::read(&packed).unwrap()
    );
}

#[test]
fn prepare_refuses_a_damaged_document_and_leaves_nothing_behind() {
    let scratch = Scratch::new("prepare-damaged");
    let picture = scratch.file("picture.png", &png::encode(&gradient(64, 48)));
    let path = project(&scratch, &archive_without_preview(80));
    let mut damaged = fs::read(&path).unwrap();
    *damaged.last_mut().unwrap() ^= 1; // a solid's bytes, not the document's
    fs::write(&path, &damaged).unwrap();
    let output = scratch.0.join("prepared");
    let (code, text) = prepare(&path, &picture, &output);
    assert_eq!(code, 1);
    assert!(text.contains("checksum"), "{text}");
    assert!(!output.exists());
    assert_eq!(fs::read(&path).unwrap(), damaged);
}

#[test]
fn prepare_sweeps_only_what_a_crashed_process_left_for_this_document() {
    let scratch = Scratch::new("prepare-sweep");
    let picture = scratch.file("picture.png", &png::encode(&gradient(64, 48)));
    let document = scratch.file("saved.3dm", &archive_without_preview(80));
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    let aged = |name: &str| {
        let path = scratch.file(name, b"left");
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        path
    };
    let abandoned = aged(".saved.3dm.preview-1.tmp");
    let other = aged(".other.3dm.preview-1.tmp");
    let users = aged("saved.3dm.preview-1.tmp");
    let live = scratch.file(".saved.3dm.preview-2.tmp", b"in use");
    let output = scratch.0.join("prepared");
    assert_eq!(prepare(&document, &picture, &output).0, 0);
    assert!(!abandoned.exists());
    assert!(other.exists() && users.exists() && live.exists());
}

#[test]
fn thumbnail_command_writes_a_bounded_png_and_fails_without_a_preview() {
    let scratch = Scratch::new("cli");
    let golden = scratch.file("golden.3dm", &reference_archive());
    let output = scratch.0.join("thumb.png");
    let (code, text) = cli(&[
        "thumbnail",
        golden.to_str().unwrap(),
        output.to_str().unwrap(),
        "6",
    ]);
    assert_eq!(code, 0, "{text}");
    let thumbnail = png::decode(&fs::read(&output).unwrap()).unwrap();
    assert_eq!((thumbnail.width, thumbnail.height), (6, 4));

    let bare = scratch.file("bare.3dm", &archive_without_preview(80));
    let missing = scratch.0.join("missing.png");
    let (code, text) = cli(&[
        "thumbnail",
        bare.to_str().unwrap(),
        missing.to_str().unwrap(),
        "128",
    ]);
    assert_eq!(code, 1);
    assert!(text.contains("no embedded preview"), "{text}");
    assert!(!missing.exists());
    let (code, _) = cli(&[
        "thumbnail",
        golden.to_str().unwrap(),
        missing.to_str().unwrap(),
        "0",
    ]);
    assert_eq!(code, 1);
}

#[test]
fn embed_command_reads_a_png_capture() {
    let scratch = Scratch::new("embed-cli");
    let document = scratch.file("document.3dm", &archive_without_preview(80));
    let capture = scratch.file("capture.png", &png::encode(&gradient(64, 48)));
    let (code, text) = cli(&[
        "embed-preview",
        document.to_str().unwrap(),
        capture.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(read_preview(&document).unwrap().unwrap(), gradient(64, 48));
    let (_, capabilities) = cli(&["--capabilities"]);
    assert!(capabilities.lines().any(|line| line == "file-preview-v1"));
    assert!(capabilities
        .lines()
        .any(|line| line == "display-proxy-equivalence-v1"));
}

#[test]
fn refuses_to_rewrite_an_archive_it_does_not_fully_understand() {
    let scratch = Scratch::new("refuse");
    let mut wrong_length = archive_without_preview(80);
    let at = wrong_length.len() - 8;
    wrong_length[at] ^= 1;
    let mut no_end_of_table = archive_without_preview(80);
    let end_of_table = no_end_of_table
        .windows(4)
        .position(|window| window == [0xFF; 4])
        .unwrap();
    no_end_of_table[end_of_table] = 0x7F;
    for (name, bytes) in [
        ("length.3dm", wrong_length),
        ("table.3dm", no_end_of_table),
        ("text.3dm", b"not an archive at all, just text".to_vec()),
    ] {
        let path = scratch.file(name, &bytes);
        assert!(embed_preview(&path, &gradient(8, 8)).is_err(), "{name}");
        assert_eq!(fs::read(&path).unwrap(), bytes, "{name} must be untouched");
        let leftovers = fs::read_dir(&scratch.0)
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .count();
        assert_eq!(leftovers, 0);
    }
}

#[test]
fn corrupt_or_truncated_previews_are_errors_never_panics() {
    let scratch = Scratch::new("corrupt");
    let path = scratch.file("golden.3dm", &reference_archive());
    embed_preview(&path, &gradient(30, 20)).unwrap();
    let valid = fs::read(&path).unwrap();
    // Every truncation either reads (previews lie early) or fails cleanly.
    for cut in (0..valid.len()).step_by(97) {
        let _ = read_preview(&scratch.file("cut.3dm", &valid[..cut]));
    }
    // A flipped bit anywhere inside the stored preview record is detected.
    let record = valid
        .windows(4)
        .position(|window| window == 0x2000_8025u32.to_le_bytes())
        .unwrap();
    for offset in [12, 30, 52, 60, 80, 120] {
        let mut damaged = valid.clone();
        damaged[record + offset] ^= 0x10;
        let result = read_preview(&scratch.file("damaged.3dm", &damaged));
        assert!(
            result.is_err(),
            "flip at record+{offset} was not detected: {result:?}"
        );
    }
    // Absurd dimensions are refused before any allocation.
    let mut huge = valid.clone();
    huge[record + 16..record + 20].copy_from_slice(&100_000i32.to_le_bytes());
    assert!(read_preview(&scratch.file("huge.3dm", &huge))
        .unwrap_err()
        .contains("outside"));
}

#[test]
fn each_checksum_layer_is_enforced_on_its_own() {
    // Record layout (8-byte lengths): tcode 4, length 8, BITMAPINFOHEADER 40, buffer size 4,
    // buffer CRC 4, method 1, nested chunk (tcode 4, length 8, zlib, CRC 4), record CRC 4.
    let scratch = Scratch::new("layers");
    let path = scratch.file("golden.3dm", &reference_archive());
    embed_preview(&path, &gradient(30, 20)).unwrap();
    let valid = fs::read(&path).unwrap();
    let record = valid
        .windows(4)
        .position(|window| window == 0x2000_8025u32.to_le_bytes())
        .unwrap();
    let length = u64::from_le_bytes(valid[record + 4..record + 12].try_into().unwrap()) as usize;
    let record_end = record + 12 + length;
    let nested_length =
        u64::from_le_bytes(valid[record + 65..record + 73].try_into().unwrap()) as usize;
    let nested_crc = record + 73 + nested_length - 4;
    let reseal = |bytes: &mut Vec<u8>| {
        // Recompute the record CRC over its direct bytes so only the inner layer can object.
        let direct = &bytes[record + 12..record + 61];
        let crc = narwhal_document_core::zlib::crc32(direct).to_le_bytes();
        bytes[record_end - 4..record_end].copy_from_slice(&crc);
    };
    let mut buffer_crc = valid.clone();
    buffer_crc[record + 56] ^= 0x01;
    reseal(&mut buffer_crc);
    let mut zlib_chunk_crc = valid.clone();
    zlib_chunk_crc[nested_crc] ^= 0x01;
    let mut record_crc = valid.clone();
    record_crc[record + 12 + 24] ^= 0x01; // biXPelsPerMeter: covered only by the record CRC
    for (name, bytes) in [
        ("buffer", buffer_crc),
        ("zlib chunk", zlib_chunk_crc),
        ("record", record_crc),
    ] {
        let error = read_preview(&scratch.file("layer.3dm", &bytes)).unwrap_err();
        assert!(error.contains("CRC"), "{name}: {error}");
    }
    let mut resealed = valid.clone();
    reseal(&mut resealed);
    assert_eq!(
        resealed, valid,
        "resealing an intact record must be a no-op"
    );
}

#[test]
fn unreadable_paths_are_errors() {
    assert!(read_preview(Path::new("/nonexistent/narwhal/preview.3dm")).is_err());
}

#[test]
fn tile_previews_keep_the_library_grid_under_a_transparent_render() {
    use narwhal_document_core::preview::{TILE_FILL, TILE_GRID_STEP};
    let scratch = Scratch::new("tile-cli");
    let document = scratch.file("document.3dm", &archive_without_preview(80));
    // A transparent 256x144 render with one opaque grey square in the middle.
    let (width, height) = (256u32, 144u32);
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let inside = (100..156).contains(&x) && (50..94).contains(&y);
            pixels.extend_from_slice(if inside {
                &[128, 128, 128, 255]
            } else {
                &[0, 0, 0, 0]
            });
        }
    }
    let render = scratch.file(
        "render.png",
        &png::encode(&Rgba::new(width, height, pixels).unwrap()),
    );
    let (code, text) = cli(&[
        "embed-tile-preview",
        document.to_str().unwrap(),
        render.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{text}");
    let stored = read_preview(&document).unwrap().unwrap();
    assert_eq!((stored.width, stored.height), (width, height));
    let at = |x: u32, y: u32| {
        let i = ((y * width + x) * 4) as usize;
        [stored.pixels[i], stored.pixels[i + 1], stored.pixels[i + 2]]
    };
    assert_eq!(
        at(5, 5),
        TILE_FILL,
        "background is the Library tile fill, not white"
    );
    let line = at(TILE_GRID_STEP, 5);
    assert_eq!(
        line,
        [166, 177, 191],
        "grid lines are the Library's, over the grey"
    );
    assert!(
        line.iter().zip(TILE_FILL).all(|(l, f)| *l < f),
        "grid lines are darker: {line:?}"
    );
    assert_eq!(
        at(5, TILE_GRID_STEP),
        line,
        "horizontal and vertical lines match"
    );
    assert_eq!(
        at(128, 72),
        [128, 128, 128],
        "opaque render pixels are unchanged"
    );
    let (_, capabilities) = cli(&["--capabilities"]);
    assert!(capabilities
        .lines()
        .any(|line| line == "file-preview-tile-v1"));
}
