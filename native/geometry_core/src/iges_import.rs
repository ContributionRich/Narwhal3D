//! Native IGES import (#970): the entities of an IGES file as exact pieces.
//!
//! Solids, shells and faces are BinTools shapes with the surfaces of the file; curves are NURBS
//! records and points are coordinates. Nothing is meshed or fitted: a curve without an exact
//! form (an offset curve) is reported as failed.

use crate::exact_conversion::edge_curves_json;
use crate::iges::{Failure, IGES_UNITS};
use crate::recipe::write_detail;
use crate::{
    adapter_error, output_metadata_is_valid, spans_overlap, ERROR_INVALID_ARGUMENT,
    ERROR_LIMIT_EXCEEDED, ERROR_UNEXPECTED_FAILURE, MAX_BUFFER_BYTES,
};
use serde_json::{json, Value};
use std::ffi::{c_char, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::Mutex;

pub const CAPABILITY: u64 = 1 << 14;

/// Piece kinds, in the adapter's order.
pub const KINDS: [&str; 5] = ["solids", "shells", "faces", "curves", "points"];

extern "C" {
    fn narwhal_occt_adapter_iges_import(
        path: *const c_char,
        unit_mm: f64,
        detail: *mut c_char,
        detail_capacity: usize,
        status: *mut i32,
    ) -> *mut c_void;
    fn narwhal_occt_adapter_blob_data(blob: *const c_void) -> *const u8;
    fn narwhal_occt_adapter_blob_size(blob: *const c_void) -> usize;
    fn narwhal_occt_adapter_blob_free(blob: *mut c_void);
}

/// Decodes `IgesBlob` in cpp/iges_import.inc.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.0.len() {
            return None;
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Some(head)
    }
    fn integer(&mut self) -> Option<i64> {
        Some(i64::from_ne_bytes(self.bytes(8)?.try_into().ok()?))
    }
    fn number(&mut self) -> Option<f64> {
        Some(f64::from_ne_bytes(self.bytes(8)?.try_into().ok()?))
    }
    fn text(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.integer()?).ok()?;
        self.bytes(n)
    }
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let n = self.integer()?;
        (0..n).map(|_| item(self)).collect()
    }
}

/// `[u32 LE header length][header JSON][piece bytes...]`, as README.md documents.
fn pack(blob: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader(blob);
    let flag = r.integer()?;
    let unit = IGES_UNITS.iter().find(|u| i64::from(u.2) == flag)?;
    let unit_mm = r.number()?;
    let resolution = r.number()?;
    let scale = r.number()?;
    let levels = r.list(|r| {
        let level = r.integer()?;
        Some(json!([level, String::from_utf8_lossy(r.text()?).trim()]))
    })?;
    let pair = |r: &mut Reader| Some((r.integer()?, r.integer()?));
    let left_out = r.list(pair)?;
    let failed = r.list(pair)?;
    let mut body = Vec::new();
    let pieces = r.list(|r| {
        let kind = *KINDS.get(usize::try_from(r.integer()?).ok()?)?;
        let (level, entity, directory) = (r.integer()?, r.integer()?, r.integer()?);
        let bytes = r.text()?;
        let at = body.len();
        match kind {
            "curves" | "points" => {
                let numbers: Vec<f64> = bytes
                    .chunks_exact(8)
                    .map(|c| f64::from_ne_bytes(c.try_into().expect("8 bytes")))
                    .collect();
                if numbers.iter().any(|n| !n.is_finite()) {
                    return None;
                }
                let text = if kind == "curves" {
                    edge_curves_json(&numbers)?
                } else {
                    json!(numbers).to_string()
                };
                body.extend_from_slice(text.as_bytes());
            }
            _ => body.extend_from_slice(bytes),
        }
        Some(json!([kind, body.len() - at, level, entity, directory]))
    })?;
    if !r.0.is_empty() {
        return None;
    }
    let failed: Vec<Value> = failed.iter().map(|(de, kind)| json!([kind, de])).collect();
    let header = json!({
        "file_unit": unit.0,
        "unit_mm": unit_mm,
        "resolution": resolution,
        "model_scale": scale,
        "levels": levels,
        "left_out": left_out,
        "failed": failed,
        "pieces": pieces,
    })
    .to_string();
    let mut out = u32::try_from(header.len()).ok()?.to_le_bytes().to_vec();
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(&body);
    Some(out)
}

/// The IGES file at `path` as exact pieces, lengths in units of `unit_mm` millimetres (0: the
/// unit of the file), packed as README.md documents.
pub fn import_iges(path: &CStr, unit_mm: f64) -> Result<Vec<u8>, Failure> {
    let failure = |code: i64, reason: &str| Failure {
        code,
        object: None,
        reason: reason.into(),
    };
    if !unit_mm.is_finite() || unit_mm < 0.0 {
        return Err(failure(ERROR_INVALID_ARGUMENT, "bad length unit"));
    }
    let (mut status, mut detail) = (0i32, [0 as c_char; 512]);
    let blob = unsafe {
        narwhal_occt_adapter_iges_import(
            path.as_ptr(),
            unit_mm,
            detail.as_mut_ptr(),
            detail.len(),
            &mut status,
        )
    };
    if blob.is_null() {
        let code = adapter_error(status);
        let reason = unsafe { CStr::from_ptr(detail.as_ptr()) }.to_string_lossy();
        return Err(if reason.is_empty() {
            failure(code, &format!("the IGES reader failed ({code})"))
        } else {
            failure(code, &reason)
        });
    }
    let packed = unsafe {
        let size = narwhal_occt_adapter_blob_size(blob);
        let data = narwhal_occt_adapter_blob_data(blob);
        let packed =
            (size <= MAX_BUFFER_BYTES).then(|| pack(std::slice::from_raw_parts(data, size)));
        narwhal_occt_adapter_blob_free(blob);
        packed
    };
    match packed {
        Some(Some(packed)) if packed.len() <= MAX_BUFFER_BYTES => Ok(packed),
        Some(None) => Err(failure(
            ERROR_UNEXPECTED_FAILURE,
            "the IGES reader gave a malformed result",
        )),
        _ => Err(failure(ERROR_LIMIT_EXCEEDED, "the IGES file is too large")),
    }
}

type CachedImport = (Vec<u8>, u64, Vec<u8>);
static LAST: Mutex<Option<CachedImport>> = Mutex::new(None);

/// The IGES file at `path` as exact pieces (caller-owned two-pass output). Returns the packed
/// size, or a negative error with `{"object": null, "reason": text}` in `detail`: -1 bad
/// arguments, -2 too large, -4 the reader failed, -7 refused (not an IGES file, or a length
/// unit that is not known).
///
/// # Safety
/// `path` a valid C string; `output` and `detail` writable for their capacities.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_iges_import_v1(
    path: *const c_char,
    unit_mm: f64,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if capacity > MAX_BUFFER_BYTES || detail_capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        if path.is_null()
            || !output_metadata_is_valid(output, capacity)
            || !output_metadata_is_valid(detail, detail_capacity)
            || spans_overlap(output, capacity, detail, detail_capacity)
        {
            return ERROR_INVALID_ARGUMENT;
        }
        let path = unsafe { CStr::from_ptr(path) };
        let name = path.to_bytes_with_nul();
        if spans_overlap(name.as_ptr(), name.len(), output, capacity)
            || spans_overlap(name.as_ptr(), name.len(), detail, detail_capacity)
        {
            return ERROR_INVALID_ARGUMENT;
        }
        write_detail(detail, detail_capacity, "");
        // The size-only call keeps its result for the identical call that follows.
        let mut last = LAST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let packed = match last.take() {
            Some((p, u, packed)) if capacity > 0 && p == name && u == unit_mm.to_bits() => packed,
            _ => match import_iges(path, unit_mm) {
                Ok(packed) => packed,
                Err(f) => {
                    let text = json!({"object": f.object, "reason": f.reason}).to_string();
                    write_detail(detail, detail_capacity, &text);
                    return f.code;
                }
            },
        };
        let length = packed.len();
        if capacity >= length {
            unsafe { ptr::copy_nonoverlapping(packed.as_ptr(), output, length) };
        } else {
            *last = Some((name.to_vec(), unit_mm.to_bits(), packed));
        }
        length as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_master::narwhal_geometry_core_shape_summary_v1;
    use crate::iges::export_iges;
    use crate::recipe::replay_recipe;
    use crate::ERROR_POLICY_REFUSED;
    use std::ffi::CString;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    const PI: f64 = std::f64::consts::PI;

    /// A file in the temporary folder, removed at the end.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(content: &[u8]) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "narwhal-iges-in-{}-{}.igs",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::write(&path, content).unwrap();
            Self(path)
        }
        fn name(&self) -> CString {
            CString::new(self.0.to_str().unwrap()).unwrap()
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// (type, form, level, parameters after the type number). Entity `i` has directory
    /// number `2 * i + 1`.
    type Entity<'a> = (u32, u32, i32, &'a str);

    fn iges(unit: &str, resolution: &str, entities: &[Entity]) -> Vec<u8> {
        let mut out = format!("{:<72}S{:>7}\n", "test", 1);
        let global = format!(
            "1H,,1H;,4Htest,8Htest.igs,1Ha,1Ha,32,38,6,308,15,4Htest,1.,{unit},1,0.,\
             15H19700101.000000,{resolution},0.,,,11,0,15H19700101.000000,;"
        );
        let mut lines = 0;
        for part in global.as_bytes().chunks(72) {
            lines += 1;
            let part = std::str::from_utf8(part).unwrap();
            out += &format!("{part:<72}G{lines:>7}\n");
        }
        let (mut directory, mut parameters, mut row) = (String::new(), String::new(), 0);
        for (i, (kind, form, level, values)) in entities.iter().enumerate() {
            let de = 2 * i + 1;
            let first = row + 1;
            for part in format!("{kind},{values};").as_bytes().chunks(64) {
                row += 1;
                let part = std::str::from_utf8(part).unwrap();
                parameters += &format!("{part:<64}{de:>8}P{row:>7}\n");
            }
            directory += &format!(
                "{kind:>8}{first:>8}{:>8}{:>8}{level:>8}{:>8}{:>8}{:>8}{:>8}D{de:>7}\n",
                0, 0, 0, 0, 0, "00000000"
            );
            directory += &format!(
                "{kind:>8}{:>8}{:>8}{:>8}{form:>8}{:>8}{:>8}{:>8}{:>8}D{:>7}\n",
                0,
                0,
                row - first + 1,
                "",
                "",
                "",
                0,
                de + 1
            );
        }
        out += &directory;
        out += &parameters;
        out += &format!(
            "{:<72}T{:>7}\n",
            format!("S{:>7}G{lines:>7}D{:>7}P{row:>7}", 1, 2 * entities.len()),
            1
        );
        out.into_bytes()
    }

    struct Imported {
        header: Value,
        pieces: Vec<Vec<u8>>,
    }
    impl Imported {
        fn kinds(&self) -> Vec<&str> {
            let rows = self.header["pieces"].as_array().unwrap();
            rows.iter().map(|p| p[0].as_str().unwrap()).collect()
        }
        fn levels(&self) -> Vec<i64> {
            let rows = self.header["pieces"].as_array().unwrap();
            rows.iter().map(|p| p[2].as_i64().unwrap()).collect()
        }
        fn json(&self, i: usize) -> Value {
            serde_json::from_slice(&self.pieces[i]).unwrap()
        }
    }

    fn unpack(packed: &[u8]) -> Imported {
        let n = u32::from_le_bytes(packed[..4].try_into().unwrap()) as usize;
        let header: Value = serde_json::from_slice(&packed[4..4 + n]).unwrap();
        let mut at = 4 + n;
        let mut pieces = Vec::new();
        for p in header["pieces"].as_array().unwrap() {
            let length = p[1].as_u64().unwrap() as usize;
            pieces.push(packed[at..at + length].to_vec());
            at += length;
        }
        assert_eq!(at, packed.len());
        Imported { header, pieces }
    }

    fn import(content: &[u8], unit_mm: f64) -> Imported {
        let file = Scratch::new(content);
        unpack(&import_iges(&file.name(), unit_mm).unwrap_or_else(|e| panic!("{}", e.reason)))
    }

    fn shape(recipe: &str) -> Vec<u8> {
        replay_recipe(recipe.as_bytes(), 0).unwrap_or_else(|e| panic!("{recipe}: {}", e.detail))
    }

    fn export(kind: &str, recipe: &str, unit: &str) -> Vec<u8> {
        let options = json!({"version": 1, "type": kind, "model_unit": unit, "file_unit": unit,
            "resolution": 0.001, "author": "", "organization": "", "file_name": "part.igs",
            "notes": [], "colors": [null], "max_degree": null, "line_ending": "lf"});
        export_iges(&[&shape(recipe)], options.to_string().as_bytes()).unwrap()
    }

    fn summary(brep: &[u8]) -> [f64; 24] {
        let mut out = [0f64; 24];
        let status = unsafe {
            narwhal_geometry_core_shape_summary_v1(brep.as_ptr(), brep.len(), out.as_mut_ptr())
        };
        assert_eq!(status, 0);
        out
    }

    fn close(a: f64, b: f64, tolerance: f64) {
        assert!((a - b).abs() <= tolerance, "{a} is not {b}");
    }

    const BOX: &str = r#"{"kind":"box","dx":4,"dy":5,"dz":6}"#;
    const CYLINDER: &str = r#"{"kind":"cylinder","radius":3,"height":5}"#;

    #[test]
    fn a_cylinder_arrives_as_three_analytic_airtight_faces() {
        let got = import(&export("solids", CYLINDER, "MM"), 1.0);
        assert_eq!(got.kinds(), ["solids"]);
        assert_eq!(got.header["file_unit"], "MM");
        assert_eq!(got.header["resolution"], 0.001);
        assert_eq!(got.header["failed"], json!([]));
        assert_eq!(got.header["left_out"], json!([]));
        assert_eq!(got.header["pieces"][0][3], 186);
        let s = summary(&got.pieces[0]);
        assert_eq!((s[1], s[2]), (1.0, 1.0), "valid, airtight");
        assert_eq!(s[3..8], [2.0, 1.0, 0.0, 0.0, 0.0], "two planes, a cylinder");
        assert_eq!(s[22], 3.0);
        close(s[21], 45.0 * PI, 1e-9);
        // The trimmed surfaces of the other export type stay three faces.
        let got = import(&export("surfaces", CYLINDER, "MM"), 1.0);
        assert_eq!(got.kinds(), ["faces"; 3]);
    }

    #[test]
    fn lengths_follow_the_wanted_unit() {
        let inches = export("solids", CYLINDER, "INCH");
        let got = import(&inches, 1.0);
        assert_eq!(got.header["file_unit"], "INCH");
        close(got.header["resolution"].as_f64().unwrap(), 0.0254, 1e-15);
        let volume = 45.0 * PI * 25.4 * 25.4 * 25.4;
        close(summary(&got.pieces[0])[21], volume, 1e-9 * volume);
        close(summary(&got.pieces[0])[20], 127.0, 1e-9);
        // 0 keeps the unit of the file.
        let got = import(&inches, 0.0);
        assert_eq!(got.header["unit_mm"], 25.4);
        assert_eq!(got.header["resolution"], 0.001);
        close(summary(&got.pieces[0])[21], 45.0 * PI, 1e-9);
        let line = iges("4,2HFT", "1.E-3", &[(110, 0, 0, "0.,0.,0.,2.,0.,0.")]);
        let got = import(&line, 10.0);
        close(
            got.json(0)[0]["poles"][1][0].as_f64().unwrap(),
            60.96,
            1e-13,
        );
        // A unit given by its name only.
        let line = iges("3,2HCM", "1.E-3", &[(116, 0, 0, "1.,2.,3.,0")]);
        assert_eq!(import(&line, 0.0).header["file_unit"], "CM");
    }

    #[test]
    fn levels_and_their_names_stay_with_the_entities() {
        let file = iges(
            "2,2HMM",
            "1.E-3",
            &[
                (110, 0, 15, "0.,0.,0.,1.,0.,0."),
                (116, 0, 7, "1.,2.,3.,0"),
                (406, 3, 15, "2,0,6HWalls "),
                (402, 7, 3, "2,1,3"),
                (406, 1, 0, "2,21,22"),
                (116, 0, -9, "4.,5.,6.,0"),
                (116, 0, 0, "7.,8.,9.,0"),
            ],
        );
        let got = import(&file, 1.0);
        // The members of the group keep their own levels; a level list gives its first.
        assert_eq!(got.kinds(), ["curves", "points", "points", "points"]);
        assert_eq!(got.levels(), [15, 7, 21, 0]);
        assert_eq!(got.header["levels"], json!([[15, "Walls"]]));
        assert_eq!(got.json(1), json!([1.0, 2.0, 3.0]));
    }

    #[test]
    fn curves_keep_their_own_poles_and_knots() {
        // A cubic whose inner knots could be removed within 1e-7, but not exactly.
        let spline = "4,3,0,0,1,0,0.,0.,0.,0.,0.5,1.,1.,1.,1.,1.,1.,1.,1.,1.,\
                      0.,0.,0.,1.,2.,0.,2.,1.00000001,0.,3.,2.,0.,4.,0.,0.,0.,1.,0.,0.,1.";
        // Three copies of the knot: the curve is only C0 there.
        let corner = "4,2,0,0,1,0,0.,0.,0.,0.5,0.5,1.,1.,1.,1.,1.,1.,1.,1.,\
                      0.,0.,0.,1.,0.,0.,2.,0.,0.,3.,0.00000001,0.,4.,0.,0.,0.,1.,0.,0.,1.";
        let file = iges(
            "2,2HMM",
            "1.E-3",
            &[(126, 0, 0, spline), (126, 0, 0, corner)],
        );
        let got = import(&file, 1.0);
        assert_eq!(got.kinds(), ["curves", "curves"]);
        let c = &got.json(0)[0];
        assert_eq!(c["knots"], json!([0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0]));
        assert_eq!(c["poles"][2], json!([2.0, 1.00000001, 0.0]));
        let c = &got.json(1)[0];
        assert_eq!(c["knots"], json!([0.0, 0.0, 0.5, 0.5, 1.0, 1.0]));
        assert_eq!(c["poles"][3], json!([3.0, 1e-8, 0.0]));
        assert_eq!(
            unsafe { narwhal_occt_adapter_iges_continuity() },
            1,
            "the setting is put back"
        );
    }
    extern "C" {
        fn narwhal_occt_adapter_iges_continuity() -> i32;
    }

    #[test]
    fn a_composite_curve_is_one_curve_head_to_tail() {
        // The arc runs counterclockwise from (1,0) to (0,1); the second line leaves (0,1).
        let file = iges(
            "2,2HMM",
            "1.E-3",
            &[
                (110, 0, 0, "0.,0.,0.,1.,0.,0."),
                (100, 0, 0, "0.,0.,0.,1.,0.,0.,1."),
                (110, 0, 0, "0.,1.,0.,0.,3.,0."),
                (102, 0, 4, "3,1,3,5"),
            ],
        );
        let got = import(&file, 1.0);
        assert_eq!(got.kinds(), ["curves"]);
        assert_eq!(got.levels(), [4]);
        let segments = got.json(0);
        let segments = segments.as_array().unwrap();
        assert_eq!(segments.len(), 3);
        let end = |s: &Value, last: bool| -> Vec<f64> {
            let poles = s["poles"].as_array().unwrap();
            let p = if last {
                &poles[poles.len() - 1]
            } else {
                &poles[0]
            };
            (0..3).map(|i| p[i].as_f64().unwrap()).collect()
        };
        for (s, (a, b)) in segments.iter().zip([
            ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            ([0.0, 1.0, 0.0], [0.0, 3.0, 0.0]),
        ]) {
            for i in 0..3 {
                close(end(s, false)[i], a[i], 1e-15);
                close(end(s, true)[i], b[i], 1e-15);
            }
        }
    }

    #[test]
    fn what_is_not_read_is_counted_or_named() {
        let file = iges(
            "2,2HMM",
            "1.E-3",
            &[
                (110, 0, 0, "0.,0.,0.,1.,0.,0."),
                (212, 0, 0, "1,2,1.,1.,1,1.5707963,0.,0,0,0.,0.,0.,2Hab"),
                (158, 0, 0, "2.,0.,0.,0."),
                (100, 0, 0, "0.,0.,0.,1.,0.,0.,1."),
                (130, 0, 0, "7,1,0,0,0,0.5,0.,0.,0.,0.,0.,1.,0.,1.5"),
            ],
        );
        let got = import(&file, 1.0);
        assert_eq!(got.kinds(), ["curves"], "{}", got.header);
        assert_eq!(got.header["left_out"], json!([[158, 1], [212, 1]]));
        assert_eq!(got.header["failed"], json!([[130, 9]]));
        // A surface swept from an offset curve: exact in the unit of the file only.
        let file = iges(
            "1,4HINCH",
            "1.E-3",
            &[
                (110, 0, 0, "5.,0.,0.,5.,0.,4."),
                (130, 0, 0, "1,1,0,0,0,1.,0.,0.,0.,0.,1.,0.,0.,1."),
                (110, 0, 0, "0.,0.,0.,0.,0.,1."),
                (120, 0, 0, "5,3,0.,1."),
            ],
        );
        assert_eq!(import(&file, 0.0).kinds(), ["faces"]);
        let got = import(&file, 1.0);
        assert_eq!(got.header["failed"], json!([[120, 7]]));
        assert!(got.pieces.is_empty());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_refused() {
        let missing = CString::new("/nowhere/none.igs").unwrap();
        let e = import_iges(&missing, 1.0).unwrap_err();
        assert_eq!(e.code, ERROR_POLICY_REFUSED);
        for content in [&b""[..], b"solid\nnot an IGES file\n"] {
            let file = Scratch::new(content);
            let e = import_iges(&file.name(), 1.0).unwrap_err();
            assert_eq!(e.reason, "it could not be read as IGES");
        }
        let file = Scratch::new(&iges("3,6HCUBITS", "1.E-3", &[(116, 0, 0, "1.,2.,3.,0")]));
        let e = import_iges(&file.name(), 1.0).unwrap_err();
        assert_eq!(e.reason, "its length unit is not known: CUBITS");
        for bad in [-1.0, f64::NAN, f64::INFINITY] {
            let e = import_iges(&file.name(), bad).unwrap_err();
            assert_eq!(e.code, ERROR_INVALID_ARGUMENT);
        }
    }

    #[test]
    fn an_entity_with_damaged_references_is_named_and_not_transferred() {
        let whole = String::from_utf8(export("solids", BOX, "MM")).unwrap();
        let line = iges("2,2HMM", "1.E-3", &[(110, 0, 0, "0.,0.,0.,1.,0.,0.")]);
        assert_eq!(import(&line, 1.0).header["failed"], json!([]));
        // The solid is D1, its shell D3 with the faces D5, D45, ...; one
        // reference is bad: to an entity that is not there, to one of another type, to itself.
        for (good, bad, failed) in [
            ("186,3,1,0;  ", "186,999,1,0;", json!([186, 1])),
            ("186,3,1,0;", "186,1,1,0;", json!([186, 1])),
            ("514,6,5,0,45,", "514,6,5,0,99,", json!([186, 1])),
            ("514,6,5,0,45,", "514,6,5,0,03,", json!([186, 1])),
            ("510,7,1,1,15;", "510,7,1,1,05;", json!([186, 1])),
            // Edge 99 of twelve, vertex 9 of eight.
            ("508,4,0,17,1,0,0,0,", "508,4,0,17,99,0,0,", json!([186, 1])),
            ("504,12,19,21,1,", "504,12,19,21,9,", json!([186, 1])),
        ] {
            assert_eq!(whole.matches(good).count(), 1, "{good}");
            let width = good.len();
            let bad = format!("{bad:<width$}");
            let got = import(whole.replace(good, &bad).as_bytes(), 1.0);
            let named = got.header["failed"].as_array().unwrap();
            assert!(named.contains(&failed), "{bad}: {}", got.header);
            assert!(!got.kinds().contains(&"solids"), "{bad}: {}", got.header);
        }
    }

    #[test]
    fn the_c_abi_is_two_pass_and_validates_its_spans() {
        let file = Scratch::new(&export("solids", BOX, "MM"));
        let name = file.name();
        let mut detail = [0u8; 256];
        let mut call = |path: *const c_char, out: *mut u8, capacity: usize| unsafe {
            narwhal_geometry_core_iges_import_v1(
                path,
                1.0,
                out,
                capacity,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        let need = call(name.as_ptr(), ptr::null_mut(), 0);
        assert!(need > 0);
        let mut short = vec![7u8; need as usize - 1];
        assert_eq!(call(name.as_ptr(), short.as_mut_ptr(), short.len()), need);
        assert!(short.iter().all(|b| *b == 7), "a short buffer is untouched");
        let mut out = vec![0u8; need as usize];
        assert_eq!(call(name.as_ptr(), out.as_mut_ptr(), out.len()), need);
        let got = unpack(&out);
        close(summary(&got.pieces[0])[21], 120.0, 1e-9);
        assert_eq!(
            call(ptr::null(), ptr::null_mut(), 0),
            ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            call(name.as_ptr(), ptr::null_mut(), 9),
            ERROR_INVALID_ARGUMENT
        );
        let inside = name.as_ptr().cast_mut().cast();
        assert_eq!(call(name.as_ptr(), inside, 4), ERROR_INVALID_ARGUMENT);
        let missing = CString::new("/nowhere/none.igs").unwrap();
        assert_eq!(
            call(missing.as_ptr(), ptr::null_mut(), 0),
            ERROR_POLICY_REFUSED
        );
        let text = CStr::from_bytes_until_nul(&detail).unwrap();
        let text: Value = serde_json::from_slice(text.to_bytes()).unwrap();
        assert_eq!(
            text,
            json!({"object": null, "reason": "it could not be read as IGES"})
        );
    }
}
