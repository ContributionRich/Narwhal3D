//! Native STEP export (#234 blocker A1): `occt_backend.export_step` without Python.
//!
//! Exact BinTools input, `STEPControl_AsIs` (analytic faces stay analytic), the length
//! unit both declared and assumed for the numbers (`xstep.cascade.unit` and
//! `write.step.unit`), restored afterwards. Output is the STEP file bytes.

use crate::{
    adapter_error, output_metadata_is_valid, span_metadata_is_valid, spans_overlap,
    ADAPTER_BUFFER_TOO_SMALL, ADAPTER_OK, ERROR_INVALID_ARGUMENT, ERROR_LIMIT_EXCEEDED,
    ERROR_UNEXPECTED_FAILURE, MAX_BUFFER_BYTES,
};
use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::Mutex;

/// Independent inspection of trusted exact STEP round-trip B-reps.
///
/// # Safety
/// Source and actual spans must be live, and report must be disjoint and hold 15 doubles.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_step_witness_v1(
    source: *const u8,
    ns: usize,
    actual: *const u8,
    na: usize,
    factor: f64,
    mode: u32,
    report: *mut f64,
) -> i32 {
    extern "C" {
        fn narwhal_occt_adapter_step_witness(
            source: *const u8,
            ns: usize,
            actual: *const u8,
            na: usize,
            factor: f64,
            mode: u32,
            report: *mut f64,
        ) -> i32;
    }
    if mode > 2
        || !factor.is_finite()
        || factor <= 0.
        || ns == 0
        || na == 0
        || ns > MAX_BUFFER_BYTES
        || na > MAX_BUFFER_BYTES
        || !span_metadata_is_valid(source, ns)
        || !span_metadata_is_valid(actual, na)
        || !span_metadata_is_valid(report.cast_const(), 15)
        || spans_overlap(source, ns, report.cast(), 120)
        || spans_overlap(actual, na, report.cast(), 120)
    {
        return -1;
    }
    unsafe { narwhal_occt_adapter_step_witness(source, ns, actual, na, factor, mode, report) }
}
pub const CAPABILITY: u64 = 1 << 12;

/// The OCCT unit names behind `occt_backend.STEP_UNITS` (the app's model units).
pub const STEP_UNITS: &[&str] = &[
    "MM", "CM", "M", "KM", "INCH", "FT", "UM", "MI", "MIL", "UIN",
];

extern "C" {
    fn narwhal_occt_adapter_step_export(
        input: *const u8,
        length: usize,
        unit: *const c_char,
        status: *mut i32,
    ) -> *mut c_void;
    fn narwhal_occt_adapter_step_import(
        path: *const c_char,
        unit: *const c_char,
        status: *mut i32,
    ) -> *mut c_void;
    fn narwhal_occt_adapter_blob_data(blob: *const c_void) -> *const u8;
    fn narwhal_occt_adapter_blob_size(blob: *const c_void) -> usize;
    fn narwhal_occt_adapter_blob_free(blob: *mut c_void);
    fn narwhal_occt_adapter_step_compound_export_v1(
        inputs: *const *const u8,
        lengths: *const usize,
        count: usize,
        unit: *const c_char,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Verify a cold STEP operand: 0 = verified, 1 = not one valid airtight solid,
/// 2 = not byte-identical to exact replay (including replay refusal).
/// # Safety
/// Both input spans must be readable. B-rep bytes must come from the trusted
/// master store, not directly from an unsupervised archive.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_verify_step_master_v1(
    data: *const u8,
    length: usize,
    recipe: *const u8,
    recipe_length: usize,
) -> i64 {
    if length == 0
        || length > MAX_BUFFER_BYTES
        || recipe_length == 0
        || recipe_length > MAX_BUFFER_BYTES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(data, length) || !span_metadata_is_valid(recipe, recipe_length) {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        use crate::exact_conversion::{narwhal_geometry_core_shape_facts_v1, SHAPE_FACTS_LEN};
        let mut facts = [0; SHAPE_FACTS_LEN];
        let status =
            unsafe { narwhal_geometry_core_shape_facts_v1(data, length, facts.as_mut_ptr()) };
        if status != 0 {
            return status;
        }
        if facts[..3] != [1, 1, 1] {
            return 1;
        }
        let recipe = unsafe { std::slice::from_raw_parts(recipe, recipe_length) };
        let bytes = unsafe { std::slice::from_raw_parts(data, length) };
        match crate::recipe::replay_recipe(recipe, 0) {
            Ok(replayed) if replayed == bytes => 0,
            _ => 2,
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Export exact BinTools bytes as a STEP file in `unit`.
pub fn export_step(brep: &[u8], unit: &str) -> Result<Vec<u8>, i64> {
    if brep.is_empty() || !STEP_UNITS.contains(&unit) {
        return Err(ERROR_INVALID_ARGUMENT);
    }
    let unit = CString::new(unit).map_err(|_| ERROR_INVALID_ARGUMENT)?;
    let mut status = 0i32;
    let blob = unsafe {
        narwhal_occt_adapter_step_export(brep.as_ptr(), brep.len(), unit.as_ptr(), &mut status)
    };
    if blob.is_null() {
        return Err(if status == 0 {
            ERROR_UNEXPECTED_FAILURE
        } else {
            adapter_error(status)
        });
    }
    let out = unsafe {
        let size = narwhal_occt_adapter_blob_size(blob);
        let data = narwhal_occt_adapter_blob_data(blob);
        let copy = if size == 0 || data.is_null() || size > MAX_BUFFER_BYTES {
            Err(ERROR_LIMIT_EXCEEDED)
        } else {
            Ok(std::slice::from_raw_parts(data, size).to_vec())
        };
        narwhal_occt_adapter_blob_free(blob);
        copy
    }?;
    Ok(out)
}

type CachedExport = (Vec<u8>, Result<Vec<u8>, i64>);
static LAST: Mutex<Option<CachedExport>> = Mutex::new(None);

fn export_impl(
    input: *const u8,
    length: usize,
    unit: *const c_char,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || !span_metadata_is_valid(input, length) || unit.is_null() {
        return ERROR_INVALID_ARGUMENT;
    }
    if length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !output_metadata_is_valid(output, capacity) {
        return ERROR_INVALID_ARGUMENT;
    }
    let unit = unsafe { std::ffi::CStr::from_ptr(unit) };
    let Ok(unit) = unit.to_str() else {
        return ERROR_INVALID_ARGUMENT;
    };
    let brep = unsafe { std::slice::from_raw_parts(input, length) };
    let mut key = brep.to_vec();
    key.push(0);
    key.extend_from_slice(unit.as_bytes());
    let mut last = match LAST.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if !matches!(&*last, Some((cached, _)) if *cached == key) {
        *last = Some((key, export_step(brep, unit)));
    }
    let Some((_, result)) = &*last else {
        return ERROR_UNEXPECTED_FAILURE;
    };
    match result {
        Err(code) => {
            let code = *code;
            *last = None;
            code
        }
        Ok(bytes) if capacity >= bytes.len() => {
            unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
            let n = bytes.len() as i64;
            *last = None;
            n
        }
        Ok(bytes) => bytes.len() as i64,
    }
}

/// Export exact BinTools bytes as a STEP file (caller-owned two-pass output).
///
/// `unit` is a NUL-terminated OCCT unit name from `STEP_UNITS`. Returns the file size, or
/// a negative error: -1 invalid input/unit, -4 OCCT transfer/write failure, -5 malformed BRep.
///
/// # Safety
///
/// `input` readable for `length` bytes, `unit` a valid C string, `output` writable for
/// `capacity` bytes when nonzero.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_step_export_v1(
    input: *const u8,
    length: usize,
    unit: *const c_char,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        export_impl(input, length, unit, output, capacity)
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Piece kinds of an import, in the adapter's kind-byte order.
pub const IMPORT_KINDS: [&str; 4] = ["solids", "shells", "faces", "edges"];

/// Re-pack the adapter's import blob as `[u32 LE header length][header JSON
/// {"file_units": [...], "pieces": [[kind, length], ...]}][piece BinTools bytes...]`, refusing
/// a truncated or unknown record.
pub fn pack_import(blob: &[u8]) -> Option<Vec<u8>> {
    let nul = blob.iter().position(|&b| b == 0)?;
    let units: Vec<&str> = std::str::from_utf8(&blob[..nul])
        .ok()?
        .split_terminator('\n')
        .collect();
    let mut at = nul + 1;
    let mut pieces = Vec::new();
    let mut body = Vec::new();
    while at < blob.len() {
        let kind = *IMPORT_KINDS.get(usize::from(blob[at]))?;
        let size = u64::from_le_bytes(blob.get(at + 1..at + 9)?.try_into().ok()?);
        let size = usize::try_from(size).ok()?;
        let bytes = blob.get(at + 9..at.checked_add(9)?.checked_add(size)?)?;
        if bytes.is_empty() {
            return None;
        }
        pieces.push(serde_json::json!([kind, size]));
        body.extend_from_slice(bytes);
        at += 9 + size;
    }
    let header =
        serde_json::to_vec(&serde_json::json!({"file_units": units, "pieces": pieces})).ok()?;
    let mut out = Vec::with_capacity(4 + header.len() + body.len());
    out.extend_from_slice(&u32::try_from(header.len()).ok()?.to_le_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(&body);
    Some(out)
}

/// Read the STEP file at `path` into top-level exact pieces converted to `unit`.
pub fn import_step(path: &CStr, unit: &CStr) -> Result<Vec<u8>, i64> {
    let mut status = 0i32;
    let blob =
        unsafe { narwhal_occt_adapter_step_import(path.as_ptr(), unit.as_ptr(), &mut status) };
    if blob.is_null() {
        return Err(if status == 0 {
            ERROR_UNEXPECTED_FAILURE
        } else {
            adapter_error(status)
        });
    }
    let packed = unsafe {
        let size = narwhal_occt_adapter_blob_size(blob);
        let data = narwhal_occt_adapter_blob_data(blob);
        let packed = if size == 0 || data.is_null() || size > MAX_BUFFER_BYTES {
            Err(ERROR_LIMIT_EXCEEDED)
        } else {
            pack_import(std::slice::from_raw_parts(data, size)).ok_or(ERROR_UNEXPECTED_FAILURE)
        };
        narwhal_occt_adapter_blob_free(blob);
        packed
    }?;
    if packed.len() > MAX_BUFFER_BYTES {
        return Err(ERROR_LIMIT_EXCEEDED);
    }
    Ok(packed)
}

static LAST_IMPORT: Mutex<Option<CachedExport>> = Mutex::new(None);

/// Import a STEP file (caller-owned two-pass output, see `pack_import`). `path` and `unit`
/// are NUL-terminated; the unit is any OCCT length-unit name. Returns the packed size or a
/// negative error: -1 invalid input, -4 the reader failed, -7 OCCT does not know the unit.
///
/// # Safety
///
/// `path` and `unit` valid C strings, `output` writable for `capacity` bytes when nonzero.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_step_import_v1(
    path: *const c_char,
    unit: *const c_char,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if path.is_null() || unit.is_null() || !output_metadata_is_valid(output, capacity) {
            return ERROR_INVALID_ARGUMENT;
        }
        if capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let (path, unit) = unsafe { (CStr::from_ptr(path), CStr::from_ptr(unit)) };
        let mut key = path.to_bytes().to_vec();
        key.push(0);
        key.extend_from_slice(unit.to_bytes());
        let mut last = match LAST_IMPORT.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if !matches!(&*last, Some((cached, _)) if *cached == key) {
            *last = Some((key, import_step(path, unit)));
        }
        let Some((_, result)) = &*last else {
            return ERROR_UNEXPECTED_FAILURE;
        };
        match result {
            Err(code) => {
                let code = *code;
                *last = None;
                code
            }
            Ok(bytes) if capacity >= bytes.len() => {
                unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
                let n = bytes.len() as i64;
                *last = None;
                n
            }
            Ok(bytes) => bytes.len() as i64,
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

const MAX_COMPOUND_ITEMS: usize = 65_536;

fn compound_export_impl(
    inputs: *const *const u8,
    lengths: *const usize,
    count: usize,
    unit: *const c_char,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if count == 0 || inputs.is_null() || lengths.is_null() || unit.is_null() {
        return ERROR_INVALID_ARGUMENT;
    }
    if count > MAX_COMPOUND_ITEMS || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(inputs, count)
        || !span_metadata_is_valid(lengths, count)
        || !output_metadata_is_valid(output, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let inputs_bytes = count.saturating_mul(std::mem::size_of::<*const u8>());
    let lengths_bytes = count.saturating_mul(std::mem::size_of::<usize>());
    if spans_overlap(output, capacity, inputs.cast::<u8>(), inputs_bytes)
        || spans_overlap(output, capacity, lengths.cast::<u8>(), lengths_bytes)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let unit_cstr = unsafe { std::ffi::CStr::from_ptr(unit) };
    let unit_bytes = unit_cstr.to_bytes_with_nul();
    if spans_overlap(output, capacity, unit.cast::<u8>(), unit_bytes.len()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let Ok(unit_str) = unit_cstr.to_str() else {
        return ERROR_INVALID_ARGUMENT;
    };
    if !STEP_UNITS.contains(&unit_str) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut total_bytes: usize = 0;
    for index in 0..count {
        let (data, length) = unsafe { (*inputs.add(index), *lengths.add(index)) };
        if length == 0 || !span_metadata_is_valid(data, length) {
            return ERROR_INVALID_ARGUMENT;
        }
        if length > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        total_bytes = match total_bytes.checked_add(length) {
            Some(sum) if sum <= MAX_BUFFER_BYTES => sum,
            _ => return ERROR_LIMIT_EXCEEDED,
        };
        if spans_overlap(output, capacity, data, length) {
            return ERROR_INVALID_ARGUMENT;
        }
    }
    let mut required = 0usize;
    let status = unsafe {
        narwhal_occt_adapter_step_compound_export_v1(
            inputs,
            lengths,
            count,
            unit,
            output,
            capacity,
            &mut required,
        )
    };
    match status {
        ADAPTER_OK | ADAPTER_BUFFER_TOO_SMALL => {
            if required == 0 || required > MAX_BUFFER_BYTES {
                ERROR_LIMIT_EXCEEDED
            } else {
                required as i64
            }
        }
        other => adapter_error(other),
    }
}

/// Export `count` exact BinTools shapes composed into a `TopoDS_Compound` (or
/// passed through when `count == 1`) as STEP file bytes (caller-owned two-pass output).
///
/// # Safety
///
/// `inputs` and `lengths` address `count` valid entries; each `inputs[i]` is readable
/// for `lengths[i]` bytes; `unit` is a valid C string; `output` is writable for
/// `capacity` bytes when nonzero and must not overlap any input buffer.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_step_compound_export_v1(
    inputs: *const *const u8,
    lengths: *const usize,
    count: usize,
    unit: *const c_char,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        compound_export_impl(inputs, lengths, count, unit, output, capacity)
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_detmath::DetMath;

    extern "C" {
        fn narwhal_occt_adapter_step_unit_static(which: u32, out: *mut c_char, cap: usize) -> i32;
        fn narwhal_geometry_core_make_box_brep(
            dx: f64,
            dy: f64,
            dz: f64,
            out: *mut u8,
            cap: usize,
        ) -> i64;
    }

    fn unit_static(which: u32) -> String {
        let mut buffer = [0 as c_char; 64];
        let status = unsafe {
            narwhal_occt_adapter_step_unit_static(which, buffer.as_mut_ptr(), buffer.len())
        };
        assert_eq!(status, 0);
        unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn export_restores_the_process_global_unit_statics() {
        let required =
            unsafe { narwhal_geometry_core_make_box_brep(1., 2., 3., ptr::null_mut(), 0) };
        let mut brep = vec![0u8; required as usize];
        unsafe { narwhal_geometry_core_make_box_brep(1., 2., 3., brep.as_mut_ptr(), brep.len()) };
        let before = (unit_static(0), unit_static(1));
        let step = export_step(&brep, "INCH").expect("export");
        assert!(step.windows(4).any(|w| w == b"INCH"));
        assert_eq!((unit_static(0), unit_static(1)), before);
        assert_ne!(before.1, "INCH");
    }

    #[test]
    fn units_and_inputs_are_validated() {
        assert_eq!(export_step(&[], "MM"), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(export_step(b"x", "PARSEC"), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(export_step(b"x", "MM"), Err(crate::ERROR_MALFORMED_BREP));
    }

    fn header(packed: &[u8]) -> (serde_json::Value, &[u8]) {
        let n = u32::from_le_bytes(packed[..4].try_into().unwrap()) as usize;
        (
            serde_json::from_slice(&packed[4..4 + n]).unwrap(),
            &packed[4 + n..],
        )
    }

    #[test]
    fn cold_step_master_proof_refuses_a_different_analytic_solid() {
        let recipe = br#"{"kind":"cylinder","radius":1,"height":2}"#;
        let original = crate::recipe::replay_recipe(recipe, 0).unwrap();
        let wrong =
            crate::recipe::replay_recipe(br#"{"kind":"cylinder","radius":2,"height":2}"#, 0)
                .unwrap();
        let prove = |brep: &[u8]| unsafe {
            narwhal_geometry_core_verify_step_master_v1(
                brep.as_ptr(),
                brep.len(),
                recipe.as_ptr(),
                recipe.len(),
            )
        };
        assert_eq!(prove(&original), 0);
        assert_eq!(prove(&wrong), 2);
        assert!(prove(b"malformed") < 0);
    }

    #[test]
    fn import_reads_exact_pieces_in_the_requested_unit() {
        let cylinder =
            crate::recipe::replay_recipe(br#"{"kind":"cylinder","radius":1,"height":2}"#, 0)
                .expect("cylinder");
        let step = export_step(&cylinder, "INCH").expect("export");
        let path = std::env::temp_dir().join(format!("nw-step-import-{}.step", std::process::id()));
        std::fs::write(&path, &step).unwrap();
        let cpath = CString::new(path.to_str().unwrap()).unwrap();
        let before = unit_static(0);
        for (unit, scale) in [("MM", 25.4f64), ("INCH", 1.0)] {
            let packed = import_step(&cpath, &CString::new(unit).unwrap()).expect("import");
            let (head, body) = header(&packed);
            assert_eq!(head["file_units"], serde_json::json!(["INCH"]));
            assert_eq!(head["pieces"].as_array().unwrap().len(), 1);
            assert_eq!(head["pieces"][0][0], "solids");
            let mut facts = [0u64; crate::exact_conversion::SHAPE_FACTS_LEN];
            let status = unsafe {
                crate::exact_conversion::narwhal_geometry_core_shape_facts_v1(
                    body.as_ptr(),
                    body.len(),
                    facts.as_mut_ptr(),
                )
            };
            // Still one airtight solid of two planes and one CYLINDER after the round trip.
            assert_eq!((status, facts[2], facts[4], facts[5]), (0, 1, 2, 1));
            let mut volume = [0f64; 5];
            unsafe {
                crate::narwhal_geometry_core_volume_properties_v1(
                    body.as_ptr(),
                    body.len(),
                    1e-12,
                    0,
                    volume.as_mut_ptr(),
                )
            };
            let expected = std::f64::consts::PI * 2.0 * scale.dpowi(3);
            assert!(
                (volume[0] - expected).abs() < 1e-9 * expected,
                "{unit}: {volume:?}"
            );
        }
        assert_eq!(unit_static(0), before);
        assert_eq!(
            import_step(&cpath, &CString::new("PARSEC").unwrap()),
            Err(crate::ERROR_POLICY_REFUSED)
        );
        std::fs::remove_file(&path).unwrap();
        let missing = CString::new("/nonexistent/nw.step").unwrap();
        assert_eq!(
            import_step(&missing, &CString::new("MM").unwrap()),
            Err(crate::ERROR_KERNEL_FAILURE)
        );
    }

    #[test]
    fn import_blobs_are_validated() {
        assert!(pack_import(b"MM\n").is_none());
        assert_eq!(
            header(&pack_import(b"MM\n\0").unwrap()).0["file_units"],
            serde_json::json!(["MM"])
        );
        assert!(pack_import(b"\0\x04\x01\0\0\0\0\0\0\0x").is_none());
        assert!(pack_import(b"\0\x00\x05\0\0\0\0\0\0\0x").is_none());
    }
}
