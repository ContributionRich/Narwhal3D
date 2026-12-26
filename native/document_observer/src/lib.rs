//! Versioned exact-document observer. No CPython linkage or fallback.
//! Kind 1 reads a bounded .3dm buffer; kind 2 borrows a trusted SDK model during a
//! synchronous call. Neither input nor cancellation context escapes the call.
use sha2::{Digest, Sha256};
use std::{
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr,
};

#[repr(C)]
pub struct Buffer {
    pub ptr: *mut u8,
    pub len: usize,
}
#[repr(C)]
pub struct Request {
    pub size: u32,
    pub version: u32,
    pub kind: u32,
    pub milliseconds: u32,
    pub data: *const c_void,
    pub len: usize,
    pub cancel: Option<unsafe extern "C" fn(*mut c_void) -> i32>,
    pub cancel_context: *mut c_void,
}
#[repr(C)]
struct HashProvider {
    size: u32,
    version: u32,
    abi: Option<extern "C" fn() -> u32>,
    file: Option<unsafe extern "C" fn(usize, u64, *mut u8, usize) -> i32>,
    bytes: Option<unsafe extern "C" fn(*const u8, u64, *mut u8, usize) -> i32>,
}
extern "C" {
    fn nwo_sdk_error() -> *const std::ffi::c_char;
    fn nwo_sdk(
        request: *const Request,
        hash: *const HashProvider,
        sink: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32,
        context: *mut c_void,
    ) -> i32;
}
/// Borrowed SDK refusal for the current thread; valid until its next SDK call.
#[no_mangle]
pub extern "C" fn nwo_last_error_v1() -> *const std::ffi::c_char {
    unsafe { nwo_sdk_error() }
}
#[no_mangle]
pub extern "C" fn nwo_abi_version() -> u32 {
    1
}
extern "C" fn hash_abi() -> u32 {
    1
}
unsafe extern "C" fn hash_bytes(data: *const u8, len: u64, out: *mut u8, cap: usize) -> i32 {
    if len > isize::MAX as u64 || data.is_null() || out.is_null() || cap != 32 {
        return -1;
    }
    let digest = Sha256::digest(unsafe { std::slice::from_raw_parts(data, len as usize) });
    unsafe { ptr::copy_nonoverlapping(digest.as_ptr(), out, 32) };
    0
}
#[cfg(unix)]
unsafe extern "C" fn hash_file(fd: usize, len: u64, out: *mut u8, cap: usize) -> i32 {
    use std::{
        fs::File,
        mem::ManuallyDrop,
        os::{
            fd::{FromRawFd, RawFd},
            unix::fs::FileExt,
        },
    };
    if fd > i32::MAX as usize || out.is_null() || cap != 32 {
        return -1;
    }
    let file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd as RawFd) });
    let mut hash = Sha256::new();
    let mut offset = 0;
    let mut buffer = [0u8; 65536];
    while offset < len {
        let size = (len - offset).min(buffer.len() as u64) as usize;
        match file.read_at(&mut buffer[..size], offset) {
            Ok(0) | Err(_) => return -1,
            Ok(n) => {
                hash.update(&buffer[..n]);
                offset += n as u64;
            }
        }
    }
    unsafe { ptr::copy_nonoverlapping(hash.finalize().as_ptr(), out, 32) };
    0
}
#[cfg(not(unix))]
unsafe extern "C" fn hash_file(_: usize, _: u64, _: *mut u8, _: usize) -> i32 {
    -1
}
unsafe extern "C" fn collect(context: *mut c_void, bytes: *const u8, len: usize) -> i32 {
    if len > 32 * 1024 * 1024 || (len != 0 && bytes.is_null()) {
        return -1;
    }
    let output = unsafe { &mut *context.cast::<Vec<u8>>() };
    if output.try_reserve_exact(len).is_err() {
        return -1;
    }
    if len != 0 {
        output.extend_from_slice(unsafe { std::slice::from_raw_parts(bytes, len) });
    }
    0
}
/// Observe exact geometry and complete object attributes, never display triangles.
/// Status: 0 success, -1 null/size, -2 ABI/kind, -3 buffer/deadline, -4 SDK/read,
/// -5 allocation/output, -6 panic. On failure `out` is empty.
///
/// # Safety
/// Struct pointers must be aligned/readable/writable for their declared sizes.
/// Kind 1 data must denote `len` readable bytes. Kind 2 data must be a valid,
/// quiescent ONX_Model of the pinned SDK; it is NOT an untrusted wire format.
/// Callbacks and their context must remain valid throughout this synchronous call.
#[no_mangle]
pub unsafe extern "C" fn nwo_observe_v1(request: *const Request, out: *mut Buffer) -> i32 {
    unsafe { nwo_observe_with_hash_v1(request, ptr::null(), out) }
}

/// Same request/output contract as `nwo_observe_v1`, with an optional borrowed
/// version-2 runtime-hash provider. Null selects Rust hashing. No pointer escapes.
///
/// # Safety
/// The request/output contract of `nwo_observe_v1` applies. A non-null provider
/// must be readable for its declared size, with synchronous callable callbacks
/// and their backing runtime kept alive for the complete observation.
#[no_mangle]
pub unsafe extern "C" fn nwo_observe_with_hash_v1(
    request: *const Request,
    provider: *const c_void,
    out: *mut Buffer,
) -> i32 {
    if out.is_null() {
        return -1;
    }
    unsafe {
        ptr::write(
            out,
            Buffer {
                ptr: ptr::null_mut(),
                len: 0,
            },
        )
    };
    if request.is_null() {
        return -1;
    }
    // Read the fixed prefix before reading the rest of a versioned struct.
    let size = unsafe { ptr::read(request.cast::<u32>()) };
    if size as usize != std::mem::size_of::<Request>() {
        return -1;
    }
    let request = unsafe { &*request };
    if request.version != 1 || !matches!(request.kind, 1 | 2) {
        return -2;
    }
    if request.data.is_null()
        || request.milliseconds == 0
        || request.milliseconds > 120000
        || (request.kind == 1 && (request.len < 32 || request.len > 512 * 1024 * 1024))
        || (request.kind == 2 && request.len != 0)
    {
        return -3;
    }
    if request.kind == 1 {
        let prefix = unsafe { std::slice::from_raw_parts(request.data.cast::<u8>(), 24) };
        if prefix != b"3D Geometry File Format " {
            return -4;
        }
    }
    catch_unwind(AssertUnwindSafe(|| {
        let hash = HashProvider {
            size: std::mem::size_of::<HashProvider>() as u32,
            version: 2,
            abi: Some(hash_abi),
            file: Some(hash_file),
            bytes: Some(hash_bytes),
        };
        let hash = if provider.is_null() {
            &hash
        } else {
            if unsafe { ptr::read(provider.cast::<u32>()) } as usize
                != std::mem::size_of::<HashProvider>()
            {
                return -2;
            }
            let provider = unsafe { &*provider.cast::<HashProvider>() };
            if provider.version != 2
                || provider.abi.is_none()
                || provider.file.is_none()
                || provider.bytes.is_none()
                || provider.abi.unwrap()() != 1
            {
                return -2;
            }
            provider
        };
        let mut output = Vec::new();
        let status =
            unsafe { nwo_sdk(request, hash, collect, (&mut output as *mut Vec<u8>).cast()) };
        if status != 0 {
            return status;
        }
        let mut output = output.into_boxed_slice();
        unsafe {
            ptr::write(
                out,
                Buffer {
                    ptr: output.as_mut_ptr(),
                    len: output.len(),
                },
            )
        };
        std::mem::forget(output);
        0
    }))
    .unwrap_or(-6)
}
/// # Safety
/// `buffer` must be an unreleased buffer returned by nwo_observe_v1, or empty.
#[no_mangle]
pub unsafe extern "C" fn nwo_free_v1(buffer: Buffer) {
    if !buffer.ptr.is_null() {
        unsafe {
            drop(Box::from_raw(ptr::slice_from_raw_parts_mut(
                buffer.ptr, buffer.len,
            )))
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern "C" {
        fn nwo_fixture(
            sink: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32,
            context: *mut c_void,
        ) -> i32;
    }
    fn fixture() -> Vec<u8> {
        let mut bytes = Vec::<u8>::new();
        assert_eq!(
            unsafe { nwo_fixture(collect, (&mut bytes as *mut Vec<u8>).cast()) },
            0
        );
        bytes
    }
    fn request(bytes: &[u8]) -> Request {
        Request {
            size: std::mem::size_of::<Request>() as u32,
            version: 1,
            kind: 1,
            milliseconds: 120000,
            data: bytes.as_ptr().cast(),
            len: bytes.len(),
            cancel: None,
            cancel_context: ptr::null_mut(),
        }
    }
    fn observe(bytes: &[u8]) -> Result<Vec<u8>, i32> {
        let mut out = Buffer {
            ptr: ptr::null_mut(),
            len: 0,
        };
        let code = unsafe { nwo_observe_v1(&request(bytes), &mut out) };
        if code != 0 {
            assert!(out.ptr.is_null());
            assert_eq!(out.len, 0);
            return Err(code);
        }
        assert!(
            !out.ptr.is_null(),
            "successful observation must own a buffer"
        );
        let bytes = unsafe { std::slice::from_raw_parts(out.ptr, out.len) }.to_vec();
        unsafe { nwo_free_v1(out) };
        Ok(bytes)
    }
    #[test]
    fn named_cancellation_refusal_survives_abi_and_clears_on_success() {
        unsafe extern "C" fn cancel(_: *mut c_void) -> i32 {
            -1
        }
        let bytes = fixture();
        let mut req = request(&bytes);
        req.cancel = Some(cancel);
        let mut out = Buffer {
            ptr: ptr::null_mut(),
            len: 0,
        };
        assert_eq!(unsafe { nwo_observe_v1(&req, &mut out) }, -4);
        assert!(out.ptr.is_null());
        assert_eq!(out.len, 0);
        let error = unsafe { std::ffi::CStr::from_ptr(nwo_last_error_v1()) };
        assert_eq!(error.to_str().unwrap(), "compact observation cancelled");
        observe(&bytes).unwrap();
        assert!(unsafe { std::ffi::CStr::from_ptr(nwo_last_error_v1()) }
            .to_bytes()
            .is_empty());
    }
    #[test]
    fn borrowed_hash_provider_is_validated_and_failure_is_not_bypassed() {
        unsafe extern "C" fn fail(_: *const u8, _: u64, _: *mut u8, _: usize) -> i32 {
            -1
        }
        let bytes = fixture();
        let req = request(&bytes);
        let mut hash = HashProvider {
            size: std::mem::size_of::<HashProvider>() as u32,
            version: 2,
            abi: Some(hash_abi),
            file: Some(hash_file),
            bytes: Some(fail),
        };
        let mut out = Buffer {
            ptr: ptr::null_mut(),
            len: 0,
        };
        let invoke = |hash: &HashProvider, out: &mut Buffer| unsafe {
            nwo_observe_with_hash_v1(&req, (hash as *const HashProvider).cast(), out)
        };
        assert_eq!(invoke(&hash, &mut out), -4);
        assert!(out.ptr.is_null());
        assert_eq!(out.len, 0);
        assert_eq!(
            unsafe { std::ffi::CStr::from_ptr(nwo_last_error_v1()) }
                .to_str()
                .unwrap(),
            "compact runtime hash failed"
        );
        hash.version = 99;
        assert_eq!(invoke(&hash, &mut out), -2);
        hash.version = 2;
        hash.size = 4;
        assert_eq!(invoke(&hash, &mut out), -2);
        hash.size = std::mem::size_of::<HashProvider>() as u32;
        hash.bytes = None;
        assert_eq!(invoke(&hash, &mut out), -2);
        hash.bytes = Some(hash_bytes);
        assert_eq!(invoke(&hash, &mut out), 0);
        assert_eq!(
            unsafe { std::slice::from_raw_parts(out.ptr, out.len) },
            observe(&bytes).unwrap()
        );
        unsafe { nwo_free_v1(out) };
    }
    #[test]
    fn exact_native_fixture() {
        let bytes = fixture();
        let observed = observe(&bytes).unwrap();
        assert_eq!(&observed[..8], b"NWWIT01\0");
        assert_eq!(u32::from_le_bytes(observed[16..20].try_into().unwrap()), 1);
        assert_eq!(&observed[20..56], b"11111111-2222-3333-4444-555555555555");
        assert_eq!(observe(&bytes).unwrap(), observed);
    }
    #[test]
    fn malformed_100k_and_all_fixture_truncations() {
        let mut seed = 0x12345678u32;
        for i in 0..100000 {
            let mut bytes = vec![0u8; i % 192];
            for byte in &mut bytes {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *byte = seed as u8;
            }
            // Half reach the SDK reader, not just the signature guard.
            if i % 2 == 0 && bytes.len() >= 32 {
                bytes[..24].copy_from_slice(b"3D Geometry File Format ");
            }
            assert!(observe(&bytes).is_err(), "malformed case {i}");
        }
        let bytes = fixture();
        for len in 0..bytes.len() {
            assert!(observe(&bytes[..len]).is_err(), "truncated fixture {len}");
        }
    }
    #[test]
    fn version_size_and_deadline_refused() {
        let bytes = fixture();
        let mut req = request(&bytes);
        let mut out = Buffer {
            ptr: ptr::null_mut(),
            len: 0,
        };
        req.version = 99;
        assert_eq!(unsafe { nwo_observe_v1(&req, &mut out) }, -2);
        req.version = 1;
        req.size = 4;
        assert_eq!(unsafe { nwo_observe_v1(&req, &mut out) }, -1);
        req.size = std::mem::size_of::<Request>() as u32;
        req.milliseconds = 0;
        assert_eq!(unsafe { nwo_observe_v1(&req, &mut out) }, -3);
    }
    #[test]
    fn exported_abi_version_matches_admission_descriptor() {
        assert_eq!(
            super::nwo_abi_version(),
            narwhal_startup::admission::DOCUMENT_OBSERVER.abi
        );
    }
    #[test]
    fn wrong_version_admission_has_no_fallback() {
        use narwhal_startup::{
            admission::{self, DOCUMENT_OBSERVER},
            fixtures::{self, Stub},
        };
        let root = fixtures::scratch("observer-version");
        let path = root.join(admission::library_file(DOCUMENT_OBSERVER.stem));
        let mut stub = Stub::complete(&DOCUMENT_OBSERVER);
        stub.abi = 99;
        fixtures::build_stub(&path, &stub);
        let error =
            admission::admit(&DOCUMENT_OBSERVER, &root, Some(path.as_os_str()), None).unwrap_err();
        assert!(
            error.contains("document observer") && error.contains("ABI version 99"),
            "{error}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    /// The CPython extension was retired with the previous desktop host: the SDK glue is native-only.
    #[test]
    fn observer_source_has_no_cpython_glue() {
        for source in [
            include_str!("../observer.cpp"),
            include_str!("../native_sdk.cpp"),
        ] {
            for forbidden in [
                "PyObject",
                "PyInit_",
                "PyMODINIT_FUNC",
                "bindings.h",
                "pybind11",
                "NARWHAL_OBSERVER_NATIVE",
                "NARWHAL_COMPACT_TEST",
            ] {
                assert!(
                    !source.contains(forbidden),
                    "CPython glue returned: {forbidden}"
                );
            }
        }
    }
}
