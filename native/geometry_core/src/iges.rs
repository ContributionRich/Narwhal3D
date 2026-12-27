//! Native IGES export (#969): exact BinTools shapes as one IGES file.
//!
//! Solids go out as manifold solids (entity 186, analytic surfaces) or as trimmed surfaces
//! (entity 144); other faces as trimmed surfaces, edges as curves, vertices as points. The
//! header holds only what the caller gives: no user name, no path, and the Unix epoch as date.
//! Nothing is approximated: what the writer could only fit is refused by name.

use crate::recipe::write_detail;
use crate::{
    adapter_error, output_metadata_is_valid, span_metadata_is_valid, spans_overlap,
    ERROR_INVALID_ARGUMENT, ERROR_LIMIT_EXCEEDED, ERROR_POLICY_REFUSED, ERROR_UNEXPECTED_FAILURE,
    MAX_BUFFER_BYTES,
};
use serde_json::{json, Value};
use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::Mutex;

pub const CAPABILITY: u64 = 1 << 13;

/// Unit name, millimetres, IGES unit flag (global parameter 14).
pub const IGES_UNITS: [(&str, f64, i32); 10] = [
    ("INCH", 25.4, 1),
    ("MM", 1.0, 2),
    ("FT", 304.8, 4),
    ("MI", 1_609_344.0, 5),
    ("M", 1000.0, 6),
    ("KM", 1_000_000.0, 7),
    ("MIL", 0.0254, 8),
    ("UM", 0.001, 9),
    ("CM", 10.0, 10),
    ("UIN", 0.000_025_4, 11),
];

const MAX_ITEMS: usize = 65_536;
/// OCCT formats a header string into a 200-byte buffer.
const MAX_HEADER_TEXT: usize = 120;
/// Columns of an IGES record that hold data in the start section.
const START_LINE: usize = 72;

/// Mirrors `IgesOptions` in cpp/iges_adapter.inc.
#[repr(C)]
struct NativeOptions {
    model_unit_mm: f64,
    resolution: f64,
    author: *const c_char,
    organization: *const c_char,
    file_name: *const c_char,
    notes: *const c_char,
    colors: *const f64,
    unit_flag: i32,
    solids: i32,
    max_degree: i32,
}

extern "C" {
    fn narwhal_occt_adapter_iges_export(
        inputs: *const *const u8,
        lengths: *const usize,
        count: usize,
        options: *const NativeOptions,
        object: *mut i64,
        detail: *mut c_char,
        detail_capacity: usize,
        status: *mut i32,
    ) -> *mut c_void;
    fn narwhal_occt_adapter_blob_data(blob: *const c_void) -> *const u8;
    fn narwhal_occt_adapter_blob_size(blob: *const c_void) -> usize;
    fn narwhal_occt_adapter_blob_free(blob: *mut c_void);
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub code: i64,
    pub object: Option<usize>,
    pub reason: String,
}

fn refused(reason: impl Into<String>) -> Failure {
    Failure {
        code: ERROR_POLICY_REFUSED,
        object: None,
        reason: reason.into(),
    }
}

struct Options {
    solids: bool,
    model_unit_mm: f64,
    file_unit_mm: f64,
    unit_flag: i32,
    resolution: f64,
    author: CString,
    organization: CString,
    file_name: CString,
    notes: CString,
    colors: Vec<f64>,
    max_degree: i32,
    crlf: bool,
}

/// IGES text is 7-bit ASCII without control characters.
fn plain(name: &str, text: &str) -> Result<(), Failure> {
    if text.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        Ok(())
    } else {
        Err(refused(format!("{name} must be plain ASCII text")))
    }
}

fn parse_options(bytes: &[u8], count: usize) -> Result<Options, Failure> {
    const KEYS: [&str; 12] = [
        "type",
        "model_unit",
        "file_unit",
        "resolution",
        "author",
        "organization",
        "file_name",
        "notes",
        "colors",
        "max_degree",
        "line_ending",
        "version",
    ];
    let bad = |what: &str| refused(format!("bad IGES option {what}"));
    let value: Value = serde_json::from_slice(bytes).map_err(|_| bad("JSON"))?;
    let map = value.as_object().ok_or_else(|| bad("JSON"))?;
    if let Some(key) = map.keys().find(|k| !KEYS.contains(&k.as_str())) {
        return Err(bad(key));
    }
    if value["version"] != 1 {
        return Err(bad("version"));
    }
    let text = |key: &str| value[key].as_str().ok_or_else(|| bad(key));
    let unit = |key: &str| {
        let name = text(key)?;
        IGES_UNITS
            .iter()
            .find(|u| u.0 == name)
            .ok_or_else(|| bad(key))
    };
    let header = |key: &str| {
        let t = text(key)?;
        plain(key, t)?;
        if t.len() > MAX_HEADER_TEXT {
            return Err(refused(format!(
                "{key} is longer than {MAX_HEADER_TEXT} characters"
            )));
        }
        CString::new(t).map_err(|_| bad(key))
    };
    let (model, file) = (unit("model_unit")?, unit("file_unit")?);
    let resolution = value["resolution"]
        .as_f64()
        .filter(|r| r.is_finite() && *r > 0.0)
        .ok_or_else(|| bad("resolution"))?;
    let mut notes = String::new();
    for line in value["notes"].as_array().ok_or_else(|| bad("notes"))? {
        let line = line.as_str().ok_or_else(|| bad("notes"))?;
        plain("notes", line)?;
        // One record per 72 characters; an empty line keeps its record.
        let mut rest = if line.is_empty() { " " } else { line };
        while !rest.is_empty() {
            let (head, tail) = rest.split_at(rest.len().min(START_LINE));
            notes.push_str(head);
            notes.push('\n');
            rest = tail;
        }
    }
    let rows = value["colors"].as_array().ok_or_else(|| bad("colors"))?;
    if rows.len() != count {
        return Err(bad("colors"));
    }
    let mut colors = Vec::with_capacity(3 * count);
    for row in rows {
        if row.is_null() {
            colors.extend([-1.0; 3]);
            continue;
        }
        let rgb = row
            .as_array()
            .filter(|r| r.len() == 3)
            .ok_or_else(|| bad("colors"))?;
        for c in rgb {
            let c = c
                .as_u64()
                .filter(|c| *c <= 255)
                .ok_or_else(|| bad("colors"))?;
            colors.push(c as f64 * 100.0 / 255.0);
        }
    }
    Ok(Options {
        solids: match text("type")? {
            "solids" => true,
            "surfaces" => false,
            _ => return Err(bad("type")),
        },
        model_unit_mm: model.1,
        file_unit_mm: file.1,
        unit_flag: file.2,
        resolution,
        author: header("author")?,
        organization: header("organization")?,
        file_name: header("file_name")?,
        notes: CString::new(notes).map_err(|_| bad("notes"))?,
        colors,
        max_degree: match &value["max_degree"] {
            Value::Null => 0,
            d => d
                .as_i64()
                .filter(|d| (1..=25).contains(d))
                .ok_or_else(|| bad("max_degree"))? as i32,
        },
        crlf: match text("line_ending")? {
            "lf" => false,
            "crlf" => true,
            _ => return Err(bad("line_ending")),
        },
    })
}

/// Exact BinTools `shapes` as one IGES file. `options` is the JSON object README.md documents.
pub fn export_iges(shapes: &[&[u8]], options: &[u8]) -> Result<Vec<u8>, Failure> {
    let o = parse_options(options, shapes.len())?;
    let inputs: Vec<*const u8> = shapes.iter().map(|s| s.as_ptr()).collect();
    let lengths: Vec<usize> = shapes.iter().map(|s| s.len()).collect();
    let native = NativeOptions {
        model_unit_mm: o.model_unit_mm,
        resolution: o.resolution * o.model_unit_mm / o.file_unit_mm,
        author: o.author.as_ptr(),
        organization: o.organization.as_ptr(),
        file_name: o.file_name.as_ptr(),
        notes: o.notes.as_ptr(),
        colors: o.colors.as_ptr(),
        unit_flag: o.unit_flag,
        solids: o.solids.into(),
        max_degree: o.max_degree,
    };
    let (mut object, mut status, mut detail) = (-1i64, 0i32, [0 as c_char; 512]);
    let blob = unsafe {
        narwhal_occt_adapter_iges_export(
            inputs.as_ptr(),
            lengths.as_ptr(),
            shapes.len(),
            &native,
            &mut object,
            detail.as_mut_ptr(),
            detail.len(),
            &mut status,
        )
    };
    if blob.is_null() {
        let code = adapter_error(status);
        let reason = unsafe { CStr::from_ptr(detail.as_ptr()) }.to_string_lossy();
        return Err(Failure {
            code,
            object: usize::try_from(object).ok(),
            reason: if reason.is_empty() {
                format!("the IGES writer failed ({code})")
            } else {
                reason.into_owned()
            },
        });
    }
    let lines = unsafe {
        let size = narwhal_occt_adapter_blob_size(blob);
        let data = narwhal_occt_adapter_blob_data(blob);
        let copy = (size > 0 && size <= MAX_BUFFER_BYTES)
            .then(|| std::slice::from_raw_parts(data, size).to_vec());
        narwhal_occt_adapter_blob_free(blob);
        copy
    }
    .ok_or_else(|| Failure {
        code: ERROR_LIMIT_EXCEEDED,
        object: None,
        reason: "the IGES file is too large".into(),
    })?;
    if !o.crlf {
        return Ok(lines);
    }
    let mut out = Vec::with_capacity(lines.len() + lines.len() / 80);
    for b in lines {
        if b == b'\n' {
            out.push(b'\r');
        }
        out.push(b);
    }
    Ok(out)
}

type CachedExport = (Vec<u8>, Vec<u8>);
static LAST: Mutex<Option<CachedExport>> = Mutex::new(None);

/// `count` exact BinTools shapes as one IGES file (caller-owned two-pass output). Returns the
/// file size, or a negative error with `{"object": input index or null, "reason": text}` in
/// `detail`: -1 bad spans, -2 too large, -5 malformed shape, -7 refused (an option, or a shape
/// without an exact IGES form).
///
/// # Safety
/// `inputs` and `lengths` readable for `count` items, each input for its length, `options` for
/// `options_length` bytes; `output` and `detail` writable for their capacities.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_iges_export_v1(
    inputs: *const *const u8,
    lengths: *const usize,
    count: usize,
    options: *const u8,
    options_length: usize,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if count > MAX_ITEMS
            || options_length > MAX_BUFFER_BYTES
            || capacity > MAX_BUFFER_BYTES
            || detail_capacity > MAX_BUFFER_BYTES
        {
            return ERROR_LIMIT_EXCEEDED;
        }
        if count == 0
            || options_length == 0
            || !span_metadata_is_valid(inputs, count)
            || !span_metadata_is_valid(lengths, count)
            || !span_metadata_is_valid(options, options_length)
            || !output_metadata_is_valid(output, capacity)
            || !output_metadata_is_valid(detail, detail_capacity)
            || spans_overlap(output, capacity, detail, detail_capacity)
        {
            return ERROR_INVALID_ARGUMENT;
        }
        let clear = |data: *const u8, length: usize| {
            !spans_overlap(data, length, output, capacity)
                && !spans_overlap(data, length, detail, detail_capacity)
        };
        if !clear(inputs.cast(), count * size_of::<*const u8>())
            || !clear(lengths.cast(), count * size_of::<usize>())
            || !clear(options, options_length)
        {
            return ERROR_INVALID_ARGUMENT;
        }
        let (pointers, sizes) = unsafe {
            (
                std::slice::from_raw_parts(inputs, count),
                std::slice::from_raw_parts(lengths, count),
            )
        };
        let mut shapes = Vec::with_capacity(count);
        let mut total = options_length;
        for (&data, &length) in pointers.iter().zip(sizes) {
            total = total.saturating_add(length);
            if total > MAX_BUFFER_BYTES {
                return ERROR_LIMIT_EXCEEDED;
            }
            if length == 0 || !span_metadata_is_valid(data, length) || !clear(data, length) {
                return ERROR_INVALID_ARGUMENT;
            }
            shapes.push(unsafe { std::slice::from_raw_parts(data, length) });
        }
        write_detail(detail, detail_capacity, "");
        let options = unsafe { std::slice::from_raw_parts(options, options_length) };
        let mut key = Vec::with_capacity(total + 8 * (count + 1));
        for part in std::iter::once(&options).chain(&shapes) {
            key.extend_from_slice(&(part.len() as u64).to_le_bytes());
            key.extend_from_slice(part);
        }
        // The size-only call keeps its result for the identical call that follows.
        let mut last = LAST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = match last.take() {
            Some((cached, file)) if cached == key => file,
            _ => match export_iges(&shapes, options) {
                Ok(file) => file,
                Err(f) => {
                    let text = json!({"object": f.object, "reason": f.reason}).to_string();
                    write_detail(detail, detail_capacity, &text);
                    return f.code;
                }
            },
        };
        let length = file.len();
        if capacity >= length {
            unsafe { ptr::copy_nonoverlapping(file.as_ptr(), output, length) };
        } else {
            *last = Some((key, file));
        }
        length as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_master::narwhal_geometry_core_shape_summary_v1;
    use crate::recipe::replay_recipe;
    use std::sync::atomic::{AtomicU32, Ordering};

    extern "C" {
        fn narwhal_occt_adapter_iges_read_probe(path: *const c_char, unit_mm: f64) -> *mut c_void;
    }

    const BOX: &str = r#"{"kind":"box","dx":4,"dy":5,"dz":6}"#;
    const CYLINDER: &str = r#"{"kind":"cylinder","radius":3,"height":5}"#;

    fn shape(recipe: &str) -> Vec<u8> {
        replay_recipe(recipe.as_bytes(), 0).unwrap_or_else(|e| panic!("{recipe}: {}", e.detail))
    }

    fn options(kind: &str, change: Value) -> Vec<u8> {
        let mut o = json!({"version": 1, "type": kind, "model_unit": "MM", "file_unit": "MM",
            "resolution": 0.001, "author": "", "organization": "", "file_name": "part.igs",
            "notes": [], "colors": [null], "max_degree": null, "line_ending": "lf"});
        for (k, v) in change.as_object().unwrap() {
            o[k] = v.clone();
        }
        o.to_string().into_bytes()
    }

    fn export(kind: &str, brep: &[u8]) -> Vec<u8> {
        export_iges(&[brep], &options(kind, json!({}))).unwrap()
    }

    /// Read `file` back through OCCT's own IGES reader, numbers in `unit_mm`.
    fn read(file: &[u8], unit_mm: f64) -> Vec<u8> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "narwhal-iges-{}-{}.igs",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, file).unwrap();
        let name = CString::new(path.to_str().unwrap()).unwrap();
        let blob = unsafe { narwhal_occt_adapter_iges_read_probe(name.as_ptr(), unit_mm) };
        std::fs::remove_file(&path).unwrap();
        assert!(!blob.is_null(), "OCCT could not read the file back");
        unsafe {
            let bytes = std::slice::from_raw_parts(
                narwhal_occt_adapter_blob_data(blob),
                narwhal_occt_adapter_blob_size(blob),
            )
            .to_vec();
            narwhal_occt_adapter_blob_free(blob);
            bytes
        }
    }

    fn summary(brep: &[u8]) -> [f64; 24] {
        let mut out = [0f64; 24];
        let status = unsafe {
            narwhal_geometry_core_shape_summary_v1(brep.as_ptr(), brep.len(), out.as_mut_ptr())
        };
        assert_eq!(status, 0);
        out
    }

    /// Entity type numbers of the directory section, one per entity.
    fn entities(file: &[u8]) -> Vec<u32> {
        std::str::from_utf8(file)
            .unwrap()
            .lines()
            .filter(|l| l.as_bytes().get(72) == Some(&b'D'))
            .step_by(2)
            .map(|l| l[..8].trim().parse().unwrap())
            .collect()
    }

    fn count(file: &[u8], kind: u32) -> usize {
        entities(file).iter().filter(|k| **k == kind).count()
    }

    /// The global section, unwrapped.
    fn global(file: &[u8]) -> String {
        std::str::from_utf8(file)
            .unwrap()
            .lines()
            .filter(|l| l.as_bytes().get(72) == Some(&b'G'))
            .map(|l| l[..72].trim_end())
            .collect()
    }

    fn close(a: f64, b: f64, tolerance: f64) {
        assert!((a - b).abs() <= tolerance, "{a} is not {b}");
    }

    /// Every entity's parameters by type, unwrapped from the parameter section.
    fn parameters(file: &[u8], kind: u32) -> Vec<Vec<f64>> {
        let mut records: std::collections::BTreeMap<u32, String> = Default::default();
        for l in std::str::from_utf8(file).unwrap().lines() {
            if l.as_bytes().get(72) == Some(&b'P') {
                let owner = l[64..72].trim().parse().unwrap();
                records.entry(owner).or_default().push_str(l[..64].trim());
            }
        }
        records
            .values()
            .map(|r| r.trim_end_matches(';').split(','))
            .map(|r| r.map(|v| v.trim().parse().unwrap_or(f64::NAN)).collect())
            .filter(|r: &Vec<f64>| r[0] == f64::from(kind))
            .collect()
    }

    #[test]
    fn solids_round_trip_airtight_with_their_analytic_faces() {
        // recipe, faces by GeomAbs type (plane, cylinder, cone, sphere, torus), volume, and
        // the IGES analytic surface entities (190, 192, 194, 196, 198).
        let pi = std::f64::consts::PI;
        for (recipe, types, volume, surfaces) in [
            (BOX, [6, 0, 0, 0, 0], 120.0, [6, 0, 0, 0, 0]),
            (CYLINDER, [2, 1, 0, 0, 0], 45.0 * pi, [2, 1, 0, 0, 0]),
            (
                r#"{"kind":"cone","radius":2,"height":5}"#,
                [1, 0, 1, 0, 0],
                20.0 * pi / 3.0,
                [1, 0, 1, 0, 0],
            ),
            (
                r#"{"kind":"sphere","radius":2}"#,
                [0, 0, 0, 1, 0],
                32.0 * pi / 3.0,
                [0, 0, 0, 1, 0],
            ),
            (
                r#"{"kind":"torus","major":5,"minor":1.5}"#,
                [0, 0, 0, 0, 1],
                22.5 * pi * pi,
                [0, 0, 0, 0, 1],
            ),
            (OBLIQUE, [2, 1, 0, 0, 0], 20.0 * pi, [2, 1, 0, 0, 0]),
        ] {
            let file = export("solids", &shape(recipe));
            assert_eq!((count(&file, 186), count(&file, 144)), (1, 0), "{recipe}");
            let faces: usize = types.iter().sum();
            assert_eq!(count(&file, 510), faces, "{recipe}");
            let written = [190, 192, 194, 196, 198].map(|k| count(&file, k));
            assert_eq!(written, surfaces, "{recipe}");
            let back = summary(&read(&file, 1.0));
            assert_eq!((back[1], back[2]), (1.0, 1.0), "valid, airtight: {recipe}");
            assert_eq!(back[3..8], types.map(|n| n as f64), "{recipe}");
            assert_eq!(back[22], faces as f64, "{recipe}");
            close(back[21], volume, 1e-9 * volume);
        }
    }

    #[test]
    fn surfaces_are_trimmed_exact_faces() {
        let file = export("surfaces", &shape(BOX));
        assert_eq!((count(&file, 186), count(&file, 144)), (0, 6));
        assert_eq!(count(&file, 108), 6, "planes");
        let back = summary(&read(&file, 1.0));
        assert_eq!((back[3], back[22]), (6.0, 6.0), "six planar faces");
        // The cylinder's wall is a line turned about a line, at radius 3 from it.
        let file = export("surfaces", &shape(CYLINDER));
        assert_eq!((count(&file, 144), count(&file, 120)), (3, 1));
        assert_eq!((count(&file, 126), count(&file, 128)), (0, 0));
        let wall = &parameters(&file, 120)[0];
        close(wall[4] - wall[3], 2.0 * std::f64::consts::PI, 1e-15);
        let lines = parameters(&file, 110);
        assert_eq!(lines[1][1..], [3.0, 0.0, 0.0, 3.0, 0.0, 5.0]);
        let back = summary(&read(&file, 1.0));
        assert_eq!((back[22], back[2]), (3.0, 0.0));
        for (got, want) in back[15..21].iter().zip([-3.0, -3.0, 0.0, 3.0, 3.0, 5.0]) {
            close(*got, want, 1e-9);
        }
    }

    /// OCCT's writer fits a complete ellipse within 1e-7; the exported rim is exact.
    #[test]
    fn a_complete_ellipse_is_written_as_its_exact_rational_curve() {
        for kind in ["solids", "surfaces"] {
            let file = export(kind, &shape(OBLIQUE));
            let rims: Vec<Vec<f64>> = parameters(&file, 126)
                .into_iter()
                .filter(|c| c[5] == 0.0) // rational
                .collect();
            assert!(!rims.is_empty(), "{kind}");
            let mut on_wall = 0;
            for c in rims {
                let (k, m) = (c[1] as usize, c[2] as usize);
                assert_eq!(m, 2, "{kind}: degree");
                let weights = &c[7 + k + m + 2..][..k + 1];
                let poles = &c[7 + k + m + 2 + k + 1..][..3 * (k + 1)];
                if poles.iter().skip(2).step_by(3).all(|z| *z == 0.0) {
                    continue; // a parameter-space curve
                }
                on_wall += 1;
                for span in 0..k / 2 {
                    for t in [0.0, 0.2, 0.5, 0.9] {
                        let b = [(1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t];
                        let w: f64 = (0..3).map(|i| b[i] * weights[2 * span + i]).sum();
                        let [x, y, z] = [0, 1, 2].map(|a| {
                            let sum: f64 = (0..3)
                                .map(|i| {
                                    b[i] * weights[2 * span + i] * poles[3 * (2 * span + i) + a]
                                })
                                .sum();
                            sum / w
                        });
                        close(x * x + y * y, 4.0, 4e-13);
                        close(z, 5.0 - 0.75 * x, 1e-12);
                    }
                }
            }
            // The solid's faces share the rim; each trimmed surface has its own copy.
            assert_eq!(on_wall, if kind == "solids" { 1 } else { 2 }, "{kind}");
        }
    }

    #[test]
    fn units_convert_and_the_resolution_follows() {
        let change = json!({"model_unit": "INCH", "file_unit": "MM", "resolution": 0.01});
        let file = export_iges(&[&shape(BOX)], &options("solids", change)).unwrap();
        let header = global(&file);
        assert!(header.contains(",2,2HMM,"), "{header}");
        assert!(header.contains(",0.254,"), "{header}");
        let back = summary(&read(&file, 1.0));
        close(back[18], 4.0 * 25.4, 1e-9);
        let back = summary(&read(&file, 25.4));
        close(back[21], 120.0, 1e-9);
        for (unit, mm, flag) in IGES_UNITS {
            let change = json!({"file_unit": unit});
            let file = export_iges(&[&shape(BOX)], &options("solids", change)).unwrap();
            let name = &global(&file)[global(&file).find(&format!(",1.,{flag},")).unwrap()..];
            assert!(name.contains('H'), "{unit}: {name}");
            // The directory's vertex list holds the far corner in the file's unit.
            let far = parameters(&file, 502)[0]
                .iter()
                .skip(2)
                .fold(0f64, |a, b| a.max(*b));
            close(far * mm, 6.0, 1e-12);
        }
    }

    #[test]
    fn the_header_holds_only_what_was_given() {
        let change = json!({"author": "A. Maker", "organization": "Works, Ltd",
            "notes": ["first", "", "x".repeat(100)]});
        let file = export_iges(&[&shape(BOX)], &options("solids", change)).unwrap();
        let header = global(&file);
        assert!(header.starts_with(",,8Hpart.igs,8Hpart.igs,9HNarwhal3D,9HNarwhal3D,"));
        assert!(header.contains(",8HA. Maker,10HWorks, Ltd,"), "{header}");
        assert_eq!(header.matches("15H19700101.000000").count(), 2, "{header}");
        let text = String::from_utf8(file.clone()).unwrap();
        let start: Vec<&str> = text
            .lines()
            .filter(|l| l.as_bytes()[72] == b'S')
            .map(|l| l[..72].trim_end())
            .collect();
        assert_eq!(start, ["first", "", &"x".repeat(72), &"x".repeat(28)]);
        assert!(text.lines().all(|l| l.len() == 80));
        let plain = global(&export("solids", &shape(BOX)));
        if let Ok(user) = std::env::var("USER") {
            assert!(
                !plain.contains(&format!("{}H{user}", user.len())),
                "{plain}"
            );
        }
        assert!(plain.contains(",0.001,6.,,,11,0,"), "no author: {plain}");
        // Line endings change nothing else.
        let crlf = options("solids", json!({"line_ending": "crlf"}));
        let crlf = export_iges(&[&shape(BOX)], &crlf).unwrap();
        let lf = export("solids", &shape(BOX));
        assert!(!lf.contains(&b'\r'));
        assert_eq!(
            String::from_utf8(crlf).unwrap(),
            String::from_utf8(lf).unwrap().replace('\n', "\r\n")
        );
    }

    #[test]
    fn colors_are_written_per_object() {
        let (a, b) = (shape(BOX), shape(CYLINDER));
        for kind in ["solids", "surfaces"] {
            let change = json!({"colors": [[255, 51, 0], null]});
            let file = export_iges(&[&a, &b], &options(kind, change)).unwrap();
            assert_eq!(count(&file, 314), 1);
            close(parameters(&file, 314)[0][1], 100.0, 0.0);
            close(parameters(&file, 314)[0][2], 20.0, 1e-13);
            let directory: Vec<String> = String::from_utf8(file)
                .unwrap()
                .lines()
                .filter(|l| l.as_bytes()[72] == b'D')
                .map(str::to_string)
                .collect();
            // Directory field 13, on an entity's second line.
            let colored = |k: &str| {
                directory
                    .chunks(2)
                    .filter(|e| e[0][..8].trim() == k)
                    .filter(|e| e[1][16..24].trim().starts_with('-'))
                    .count()
            };
            let expected = if kind == "solids" {
                [1, 6, 0]
            } else {
                [0, 0, 6]
            };
            assert_eq!([colored("186"), colored("510"), colored("144")], expected);
        }
    }

    fn fixture(which: u32) -> Vec<u8> {
        extern "C" {
            fn narwhal_occt_adapter_iges_fixture(which: u32) -> *mut c_void;
        }
        unsafe {
            let blob = narwhal_occt_adapter_iges_fixture(which);
            assert!(!blob.is_null());
            let bytes = std::slice::from_raw_parts(
                narwhal_occt_adapter_blob_data(blob),
                narwhal_occt_adapter_blob_size(blob),
            )
            .to_vec();
            narwhal_occt_adapter_blob_free(blob);
            bytes
        }
    }

    #[test]
    fn what_has_no_exact_form_is_refused_with_its_index() {
        let good = shape(BOX);
        let two = json!({"colors": [null, null]});
        for (which, reason) in [(0, "a complete ellipse"), (1, "an offset curve")] {
            let bad = fixture(which);
            for kind in ["solids", "surfaces"] {
                let e = export_iges(&[&good, &bad], &options(kind, two.clone())).unwrap_err();
                assert_eq!((e.code, e.object), (ERROR_POLICY_REFUSED, Some(1)));
                assert!(e.reason.contains(reason), "{}", e.reason);
                assert!(e.reason.contains("not implemented yet"), "{}", e.reason);
            }
        }
        let low = options("solids", json!({"max_degree": 1}));
        assert!(export_iges(&[&good], &low).is_ok(), "a box needs no spline");
        let e = export_iges(&[&shape(OBLIQUE)], &low).unwrap_err();
        assert_eq!(e.object, Some(0));
        assert!(e.reason.contains("above MaxDegree=1"), "{}", e.reason);
        let e = export_iges(&[&good, b"x"], &options("solids", two)).unwrap_err();
        assert_eq!((e.code, e.object), (crate::ERROR_MALFORMED_BREP, Some(1)));
    }

    #[test]
    fn bad_options_are_refused_by_name() {
        for (change, word) in [
            (json!({"surprise": 1}), "surprise"),
            (json!({"version": 2}), "version"),
            (json!({"type": "mesh"}), "type"),
            (json!({"model_unit": "PARSEC"}), "model_unit"),
            (json!({"file_unit": null}), "file_unit"),
            (json!({"resolution": 0}), "resolution"),
            (json!({"author": "J\u{f6}rg"}), "author"),
            (json!({"author": "x".repeat(121)}), "author"),
            (json!({"organization": "a\nb"}), "organization"),
            (json!({"notes": ["tab\t"]}), "notes"),
            (json!({"colors": []}), "colors"),
            (json!({"colors": [[1, 2, 256]]}), "colors"),
            (json!({"max_degree": 0}), "max_degree"),
            (json!({"line_ending": "cr"}), "line_ending"),
        ] {
            let e = export_iges(&[&shape(BOX)], &options("solids", change)).unwrap_err();
            assert_eq!((e.code, e.object), (ERROR_POLICY_REFUSED, None));
            assert!(e.reason.contains(word), "{word}: {}", e.reason);
        }
    }

    #[test]
    fn the_c_abi_is_two_pass_and_validates_its_spans() {
        let brep = shape(CYLINDER);
        let o = options("solids", json!({}));
        let (inputs, lengths) = ([brep.as_ptr()], [brep.len()]);
        let mut detail = [0u8; 256];
        let mut call = |count: usize, o: &[u8], out: *mut u8, capacity: usize| unsafe {
            narwhal_geometry_core_iges_export_v1(
                inputs.as_ptr(),
                lengths.as_ptr(),
                count,
                o.as_ptr(),
                o.len(),
                out,
                capacity,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        let need = call(1, &o, ptr::null_mut(), 0);
        assert!(need > 0);
        let mut short = vec![7u8; need as usize - 1];
        assert_eq!(call(1, &o, short.as_mut_ptr(), short.len()), need);
        assert!(
            short.iter().all(|b| *b == 7),
            "a short buffer stays untouched"
        );
        let mut out = vec![0u8; need as usize];
        assert_eq!(call(1, &o, out.as_mut_ptr(), out.len()), need);
        assert_eq!(out, export_iges(&[&brep], &o).unwrap());
        assert_eq!(call(0, &o, ptr::null_mut(), 0), ERROR_INVALID_ARGUMENT);
        assert_eq!(call(1, &[], ptr::null_mut(), 0), ERROR_INVALID_ARGUMENT);
        assert_eq!(call(1, &o, ptr::null_mut(), 9), ERROR_INVALID_ARGUMENT);
        assert_eq!(
            call(MAX_ITEMS + 1, &o, ptr::null_mut(), 0),
            ERROR_LIMIT_EXCEEDED
        );
        let inside = brep.as_ptr().cast_mut();
        assert_eq!(call(1, &o, inside, brep.len()), ERROR_INVALID_ARGUMENT);
        assert_eq!(call(1, b"{}", ptr::null_mut(), 0), ERROR_POLICY_REFUSED);
        let text = CStr::from_bytes_until_nul(&detail).unwrap();
        let text: Value = serde_json::from_slice(text.to_bytes()).unwrap();
        assert_eq!(
            text,
            json!({"object": null, "reason": "bad IGES option version"})
        );
    }

    /// A cylinder cut by a tilted box: its rim is a complete ellipse.
    const OBLIQUE: &str = r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"cylinder","radius":2,"height":10},"b":{"kind":"box","dx":40,"dy":40,"dz":40,"xform":[[0.8,0,0.6,-16],[0,1,0,-20],[-0.6,0,0.8,17],[0,0,0,1]]}}"#;
}
