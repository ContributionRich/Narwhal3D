//! Native STEP export (#234 blocker A1): `occt_backend.export_step` without Python.
//!
//! Exact BinTools input, `STEPControl_AsIs` (analytic faces stay analytic), the length
//! unit both declared and assumed for the numbers (`xstep.cascade.unit` and
//! `write.step.unit`), restored afterwards. Output is the STEP file bytes.

use crate::{
    adapter_error, output_metadata_is_valid, span_metadata_is_valid, ERROR_INVALID_ARGUMENT,
    ERROR_LIMIT_EXCEEDED, ERROR_UNEXPECTED_FAILURE, MAX_BUFFER_BYTES,
};
use std::ffi::{c_char, c_void, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::Mutex;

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
    fn narwhal_occt_adapter_blob_data(blob: *const c_void) -> *const u8;
    fn narwhal_occt_adapter_blob_size(blob: *const c_void) -> usize;
    fn narwhal_occt_adapter_blob_free(blob: *mut c_void);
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
