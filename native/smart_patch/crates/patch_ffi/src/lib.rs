//! C ABI for the Smart Patch core.
//!
//! The surface is intentionally tiny and defensive:
//!
//! * one opaque handle (`SmartPatch`) created and destroyed by the caller,
//! * JSON in / JSON out so the ABI never exposes Rust types,
//! * `catch_unwind` around every body so a panic becomes an error code,
//! * caller-owned returned strings freed with `smart_patch_string_free`,
//! * a stable last-error message + numeric code on the handle.
//!
//! ```c
//! SmartPatch *h = smart_patch_create();
//! char *json = smart_patch_solve_json(h, spec_json);
//! if (!json) fprintf(stderr, "%s\n", smart_patch_last_error(h));
//! smart_patch_string_free(json);
//! smart_patch_destroy(h);
//! ```

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use patch_core::solver::solve_json;
use patch_core::spec::PatchError;

/// Success.
pub const SP_OK: i32 = 0;
/// Null handle / null pointer argument.
pub const SP_ERR_NULL: i32 = 1;
/// Input was not valid UTF-8.
pub const SP_ERR_UTF8: i32 = 2;
/// Spec JSON could not be parsed.
pub const SP_ERR_JSON: i32 = 3;
/// The solver rejected the problem (see last error for the typed message).
pub const SP_ERR_SOLVE: i32 = 4;
/// A panic was caught at the ABI boundary.
pub const SP_ERR_PANIC: i32 = 5;
/// Result serialisation failed.
pub const SP_ERR_INTERNAL: i32 = 6;

/// Opaque solver handle.  Owns the last error message so callers can inspect
/// it after a failed call.
pub struct SmartPatch {
    last_error: CString,
    error_code: i32,
}

impl SmartPatch {
    fn new() -> Self {
        Self {
            last_error: CString::new("").unwrap_or_default(),
            error_code: SP_OK,
        }
    }

    fn set_error(&mut self, code: i32, message: impl Into<String>) {
        self.error_code = code;
        let mut msg = message.into();
        if msg.contains('\0') {
            msg = msg.replace('\0', " ");
        }
        self.last_error = CString::new(msg).unwrap_or_default();
    }

    fn clear_error(&mut self) {
        self.error_code = SP_OK;
        self.last_error = CString::new("").unwrap_or_default();
    }
}

fn error_code_for(err: &PatchError) -> i32 {
    match err {
        PatchError::InvalidInput(_)
        | PatchError::TooFewEdges(_)
        | PatchError::OpenLoop { .. }
        | PatchError::DegenerateEdge { .. }
        | PatchError::MissingNeighbour { .. }
        | PatchError::RationalBoundaryEdge { .. }
        | PatchError::Unsupported(_) => SP_ERR_JSON,
        PatchError::ConflictingConstraints { .. }
        | PatchError::RankDeficient(_)
        | PatchError::SolverFailed(_)
        | PatchError::ToleranceNotMet { .. }
        | PatchError::NonFinite(_)
        | PatchError::LimitExceeded(_)
        | PatchError::Internal(_) => SP_ERR_SOLVE,
    }
}

/// Create a solver handle.  Returns null only if allocation fails.
///
/// # Safety
/// The returned pointer must be released exactly once with
/// [`smart_patch_destroy`].
#[no_mangle]
pub extern "C" fn smart_patch_create() -> *mut SmartPatch {
    match catch_unwind(|| Box::into_raw(Box::new(SmartPatch::new()))) {
        Ok(p) => p,
        Err(_) => ptr::null_mut(),
    }
}

/// Destroy a handle.  Null is accepted and ignored.
///
/// # Safety
/// `handle` must be a pointer returned by [`smart_patch_create`] that has not
/// been destroyed yet.
#[no_mangle]
pub unsafe extern "C" fn smart_patch_destroy(handle: *mut SmartPatch) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller guarantees a live pointer from create.
        drop(unsafe { Box::from_raw(handle) });
    }));
}

/// Solve a spec given as a UTF-8 JSON string.
///
/// Returns a newly allocated JSON result string, or null on error.  The
/// caller owns the string and must free it with [`smart_patch_string_free`].
/// On error, [`smart_patch_last_error`] and [`smart_patch_error_code`]
/// describe the failure.
///
/// # Safety
/// `handle` must be live, `spec_json` must be a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn smart_patch_solve_json(
    handle: *mut SmartPatch,
    spec_json: *const c_char,
) -> *mut c_char {
    if handle.is_null() || spec_json.is_null() {
        return ptr::null_mut();
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: checked non-null above; the caller guarantees validity.
        let h = unsafe { &mut *handle };
        h.clear_error();
        // SAFETY: the caller guarantees a NUL-terminated string.
        let text = match unsafe { CStr::from_ptr(spec_json) }.to_str() {
            Ok(t) => t,
            Err(e) => {
                h.set_error(SP_ERR_UTF8, format!("spec is not valid UTF-8: {e}"));
                return ptr::null_mut();
            }
        };
        match solve_json(text) {
            Ok(json) => match CString::new(json) {
                Ok(c) => c.into_raw(),
                Err(_) => {
                    h.set_error(SP_ERR_INTERNAL, "result JSON contains a NUL byte");
                    ptr::null_mut()
                }
            },
            Err(e) => {
                h.set_error(error_code_for(&e), e.to_string());
                ptr::null_mut()
            }
        }
    }));
    match result {
        Ok(p) => p,
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "unknown panic".to_string()
            };
            // SAFETY: handle was checked non-null and is live for this call.
            unsafe { &mut *handle }.set_error(SP_ERR_PANIC, format!("panic caught at FFI: {msg}"));
            ptr::null_mut()
        }
    }
}

/// Last error message for `handle` (empty string when the last call
/// succeeded).  Valid until the next call on the same handle.
///
/// # Safety
/// `handle` must be live or null; null returns a static empty string.
#[no_mangle]
pub unsafe extern "C" fn smart_patch_last_error(handle: *const SmartPatch) -> *const c_char {
    static EMPTY: &[u8] = b"\0";
    if handle.is_null() {
        return EMPTY.as_ptr() as *const c_char;
    }
    // SAFETY: checked non-null above; the caller guarantees a live handle.
    unsafe { &*handle }.last_error.as_ptr()
}

/// Numeric code of the last call on `handle` (0 on success, see `SP_ERR_*`).
///
/// # Safety
/// `handle` must be live or null; null returns `SP_ERR_NULL`.
#[no_mangle]
pub unsafe extern "C" fn smart_patch_error_code(handle: *const SmartPatch) -> i32 {
    if handle.is_null() {
        return SP_ERR_NULL;
    }
    // SAFETY: checked non-null above; the caller guarantees a live handle.
    unsafe { &*handle }.error_code
}

/// Free a string returned by [`smart_patch_solve_json`].  Null is ignored.
///
/// # Safety
/// `s` must be a pointer returned by this library and not freed before.
#[no_mangle]
pub unsafe extern "C" fn smart_patch_string_free(s: *mut c_char) {
    if s.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller guarantees a pointer from CString::into_raw.
        drop(unsafe { CString::from_raw(s) });
    }));
}

/// Library version (static string, never freed).
#[no_mangle]
pub extern "C" fn smart_patch_version() -> *const c_char {
    static VERSION: &[u8] = b"0.1.0\0";
    VERSION.as_ptr() as *const c_char
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_last_error_and_destroy() {
        let h = smart_patch_create();
        assert!(!h.is_null());
        unsafe {
            assert_eq!(smart_patch_error_code(h), SP_OK);
            assert_eq!(
                CStr::from_ptr(smart_patch_last_error(h)).to_str().unwrap(),
                ""
            );
            smart_patch_destroy(h);
        }
    }

    #[test]
    fn null_handles_are_safe() {
        unsafe {
            smart_patch_destroy(ptr::null_mut());
            smart_patch_string_free(ptr::null_mut());
            assert_eq!(smart_patch_error_code(ptr::null()), SP_ERR_NULL);
            assert_eq!(
                CStr::from_ptr(smart_patch_last_error(ptr::null()))
                    .to_str()
                    .unwrap(),
                ""
            );
            assert!(smart_patch_solve_json(ptr::null_mut(), ptr::null()).is_null());
        }
    }

    #[test]
    fn version_is_readable() {
        unsafe {
            assert_eq!(
                CStr::from_ptr(smart_patch_version()).to_str().unwrap(),
                "0.1.0"
            );
        }
    }
}
