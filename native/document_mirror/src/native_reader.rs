//! Python-free native document to exact transported NWMRC01 records.
use crate::NwmBuffer;
use std::{
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr,
};
#[repr(C)]
pub struct Request {
    pub size: u32,
    pub version: u32,
    pub data: *const u8,
    pub len: usize,
}
extern "C" {
    fn nwm_read_sdk(
        data: *const u8,
        len: usize,
        sink: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32,
        context: *mut c_void,
    ) -> i32;
}
#[no_mangle]
pub extern "C" fn nwm_reader_abi_version() -> u32 {
    1
}
unsafe extern "C" fn collect(context: *mut c_void, data: *const u8, len: usize) -> i32 {
    if len > 512 * 1024 * 1024 || (len > 0 && data.is_null()) {
        return -1;
    }
    let output = unsafe { &mut *context.cast::<Vec<u8>>() };
    if output.try_reserve_exact(len).is_err() {
        return -1;
    }
    if len > 0 {
        output.extend_from_slice(unsafe { std::slice::from_raw_parts(data, len) });
    }
    0
}
/// Read complete .3dm bytes through the native SDK, preserving transported bytes.
/// Status 0 success; -1 struct/null, -2 ABI, -3 length/signature, -4 SDK/CRC,
/// -5 output/allocation and -6 unwind. No failure falls back to Python.
///
/// # Safety
/// Request and output must be valid aligned struct pointers. The fixed size prefix
/// must be readable; a size-matching request must be fully readable. Data must
/// reference len readable bytes. Release successful output once with nwm_free.
#[no_mangle]
pub unsafe extern "C" fn nwm_read_v1(request: *const Request, out: *mut NwmBuffer) -> i32 {
    if out.is_null() {
        return -1;
    }
    unsafe {
        ptr::write(
            out,
            NwmBuffer {
                ptr: ptr::null_mut(),
                len: 0,
            },
        )
    };
    if request.is_null()
        || unsafe { ptr::read(request.cast::<u32>()) } as usize != std::mem::size_of::<Request>()
    {
        return -1;
    }
    let request = unsafe { &*request };
    if request.version != 1 {
        return -2;
    }
    if request.data.is_null() || request.len < 32 || request.len > 512 * 1024 * 1024 {
        return -3;
    }
    let bytes = unsafe { std::slice::from_raw_parts(request.data, request.len) };
    if &bytes[..24] != b"3D Geometry File Format " {
        return -3;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut output = Vec::<u8>::new();
        let status = unsafe {
            nwm_read_sdk(
                request.data,
                request.len,
                collect,
                (&mut output as *mut Vec<u8>).cast(),
            )
        };
        if status != 0 {
            return status;
        }
        if crate::parse(&output).is_err() {
            return -4;
        }
        crate::give(out, output);
        0
    }))
    .unwrap_or(-6)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern "C" {
        fn nwm_reader_fixture(
            negative: u32,
            sink: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32,
            context: *mut c_void,
        ) -> i32;
    }
    fn fixture(negative: bool) -> Vec<u8> {
        let mut output = Vec::<u8>::new();
        assert_eq!(
            unsafe {
                nwm_reader_fixture(
                    negative as u32,
                    collect,
                    (&mut output as *mut Vec<u8>).cast(),
                )
            },
            0
        );
        output
    }
    fn observe(bytes: &[u8]) -> Result<Vec<u8>, i32> {
        let request = Request {
            size: std::mem::size_of::<Request>() as u32,
            version: 1,
            data: bytes.as_ptr(),
            len: bytes.len(),
        };
        let mut out = NwmBuffer {
            ptr: ptr::null_mut(),
            len: 0,
        };
        let status = unsafe { nwm_read_v1(&request, &mut out) };
        if status != 0 {
            assert!(out.ptr.is_null());
            assert_eq!(out.len, 0);
            return Err(status);
        }
        assert!(!out.ptr.is_null(), "success must own records");
        let output = unsafe { std::slice::from_raw_parts(out.ptr, out.len) }.to_vec();
        unsafe { crate::nwm_free(out) };
        Ok(output)
    }
    #[test]
    fn exact_native_records_preserve_signed_zero() {
        let input = fixture(true);
        let negative = observe(&input).unwrap();
        let positive = observe(&fixture(false)).unwrap();
        let n = crate::parse(&negative).unwrap();
        let p = crate::parse(&positive).unwrap();
        assert_eq!(n.objects.len(), 1);
        assert_eq!(p.objects.len(), 1);
        assert_eq!(n.objects[0].id, "11111111-2222-3333-4444-555555555555");
        assert_ne!(
            n.objects[0].fields[6], p.objects[0].fields[6],
            "geometry must retain signed zero transport"
        );
        assert_eq!(observe(&input).unwrap(), negative);
    }
    #[test]
    fn native_process_has_no_python_runtime_symbols() {
        let executable = std::env::current_exe().unwrap();
        let symbols = std::process::Command::new("nm")
            .arg(executable)
            .output()
            .unwrap();
        assert!(symbols.status.success());
        let symbols = String::from_utf8_lossy(&symbols.stdout);
        assert!(!symbols.contains("Py_Initialize"));
        assert!(!symbols.contains("PyImport_ImportModule"));
        assert!(observe(&fixture(true)).is_ok());
    }
    #[test]
    fn malformed_100k_and_every_fixture_truncation() {
        let mut seed = 0x12345678u32;
        for i in 0..100000 {
            let mut bytes = vec![0u8; i % 192];
            for byte in &mut bytes {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *byte = seed as u8;
            }
            if i % 2 == 0 && bytes.len() >= 32 {
                bytes[..24].copy_from_slice(b"3D Geometry File Format ");
            }
            assert!(observe(&bytes).is_err(), "malformed {i}");
        }
        let bytes = fixture(true);
        for len in 0..bytes.len() {
            assert!(observe(&bytes[..len]).is_err(), "truncated {len}");
        }
    }
    #[test]
    fn exported_abi_version_matches_admission_descriptor() {
        assert_eq!(
            super::nwm_reader_abi_version(),
            narwhal_startup::admission::DOCUMENT_MIRROR.abi
        );
    }
    #[test]
    fn wrong_abi_admission_has_no_fallback() {
        use narwhal_startup::{
            admission::{self, DOCUMENT_MIRROR},
            fixtures::{self, Stub},
        };
        let root = fixtures::scratch("mirror-version");
        let path = root.join(admission::library_file(DOCUMENT_MIRROR.stem));
        let mut stub = Stub::complete(&DOCUMENT_MIRROR);
        stub.abi = 99;
        fixtures::build_stub(&path, &stub);
        let error =
            admission::admit(&DOCUMENT_MIRROR, &root, Some(path.as_os_str()), None).unwrap_err();
        assert!(
            error.contains("document mirror") && error.contains("ABI version 99"),
            "{error}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    /// The CPython extension was retired with the previous desktop host: the SDK glue is native-only.
    #[test]
    fn mirror_source_has_no_cpython_glue() {
        for source in [
            include_str!("../mirror.cpp"),
            include_str!("../native_reader.cpp"),
        ] {
            for forbidden in [
                "PyObject",
                "PyInit_",
                "PyMODINIT_FUNC",
                "bindings.h",
                "pybind11",
                "NARWHAL_DOCUMENT_MIRROR_NO_PYTHON",
            ] {
                assert!(
                    !source.contains(forbidden),
                    "CPython glue returned: {forbidden}"
                );
            }
        }
    }
}
