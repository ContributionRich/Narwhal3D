//! Rust-side tests of the C ABI surface (the crate is also built as an rlib).

use std::ffi::{CStr, CString};
use std::ptr;

use smart_patch_ffi::*;

fn valid_spec_json() -> CString {
    let spec = patch_core::demo::four_sided();
    CString::new(serde_json::to_string(&spec).unwrap()).unwrap()
}

#[test]
fn solve_roundtrip_through_c_abi() {
    unsafe {
        let h = smart_patch_create();
        assert!(!h.is_null());
        let input = valid_spec_json();
        let out = smart_patch_solve_json(h, input.as_ptr());
        assert!(!out.is_null(), "solve returned null");
        assert_eq!(smart_patch_error_code(h), SP_OK);
        assert_eq!(
            CStr::from_ptr(smart_patch_last_error(h)).to_str().unwrap(),
            ""
        );
        let text = CStr::from_ptr(out).to_str().unwrap();
        let v: serde_json::Value = serde_json::from_str(text).unwrap();
        assert!(v.get("surface").is_some());
        assert!(v.get("metrics").is_some());
        smart_patch_string_free(out);
        smart_patch_destroy(h);
    }
}

#[test]
fn invalid_json_reports_error_code_and_message() {
    unsafe {
        let h = smart_patch_create();
        let bad = CString::new("{not json").unwrap();
        let out = smart_patch_solve_json(h, bad.as_ptr());
        assert!(out.is_null());
        assert_eq!(smart_patch_error_code(h), SP_ERR_JSON);
        let msg = CStr::from_ptr(smart_patch_last_error(h)).to_str().unwrap();
        assert!(
            msg.contains("JSON") || msg.contains("invalid"),
            "message: {msg}"
        );
        smart_patch_destroy(h);
    }
}

#[test]
fn invalid_geometry_reports_input_error() {
    unsafe {
        let h = smart_patch_create();
        let empty = CString::new("{\"edges\":[]}").unwrap();
        let out = smart_patch_solve_json(h, empty.as_ptr());
        assert!(out.is_null());
        assert_eq!(smart_patch_error_code(h), SP_ERR_JSON);
        assert!(!CStr::from_ptr(smart_patch_last_error(h))
            .to_str()
            .unwrap()
            .is_empty());
        smart_patch_destroy(h);
    }
}

#[test]
fn invalid_utf8_is_rejected() {
    unsafe {
        let h = smart_patch_create();
        let bytes = [0xffu8, 0xfe, 0x00];
        let out = smart_patch_solve_json(h, bytes.as_ptr() as *const _);
        assert!(out.is_null());
        assert_eq!(smart_patch_error_code(h), SP_ERR_UTF8);
        smart_patch_destroy(h);
    }
}

#[test]
fn null_arguments_do_not_crash() {
    unsafe {
        assert!(smart_patch_solve_json(ptr::null_mut(), ptr::null()).is_null());
        smart_patch_destroy(ptr::null_mut());
        smart_patch_string_free(ptr::null_mut());
        assert_eq!(smart_patch_error_code(ptr::null()), SP_ERR_NULL);
        let h = smart_patch_create();
        assert!(smart_patch_solve_json(h, ptr::null()).is_null());
        smart_patch_destroy(h);
    }
}
