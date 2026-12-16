//! Same-byte streaming SHA256 over a caller-owned runtime-file descriptor.
//! Geometry, loaded-image authority and replacement/cache guards remain with the host.
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io,
    panic::{AssertUnwindSafe, catch_unwind},
};

const MAX_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const BLOCK_BYTES: usize = 64 * 1024;

#[cfg(unix)]
fn duplicate(descriptor: usize) -> io::Result<File> {
    use std::os::fd::BorrowedFd;
    let fd = i32::try_from(descriptor).map_err(|_| io::Error::other("descriptor"))?;
    // SAFETY: the ABI caller keeps this valid descriptor alive throughout the call.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    Ok(File::from(borrowed.try_clone_to_owned()?))
}
#[cfg(windows)]
fn duplicate(descriptor: usize) -> io::Result<File> {
    use std::os::windows::io::BorrowedHandle;
    if descriptor == 0 || descriptor > isize::MAX as usize {
        return Err(io::Error::other("descriptor"));
    }
    // SAFETY: the ABI caller owns this live readable file HANDLE, not a CRT fd.
    let borrowed = unsafe { BorrowedHandle::borrow_raw(descriptor as *mut std::ffi::c_void) };
    Ok(File::from(borrowed.try_clone_to_owned()?))
}
fn read_at(file: &File, block: &mut [u8], offset: u64) -> io::Result<usize> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_at(block, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        file.seek_read(block, offset)
    }
}
fn digest(descriptor: usize, expected_size: u64) -> Result<[u8; 32], i32> {
    if expected_size > MAX_BYTES {
        return Err(3);
    }
    digest_open(&duplicate(descriptor).map_err(|_| 1)?, expected_size)
}
pub(crate) fn digest_open(file: &File, expected_size: u64) -> Result<[u8; 32], i32> {
    if expected_size > MAX_BYTES {
        return Err(3);
    }
    let before = file.metadata().map_err(|_| 4)?;
    if !before.is_file() {
        return Err(2);
    }
    if before.len() != expected_size {
        return Err(4);
    }
    let mut hash = Sha256::new();
    let mut block = [0u8; BLOCK_BYTES];
    let mut offset = 0u64;
    while offset < expected_size {
        let count = (expected_size - offset).min(BLOCK_BYTES as u64) as usize;
        let read = match read_at(file, &mut block[..count], offset) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            value => value.map_err(|_| 4)?,
        };
        if read == 0 {
            return Err(4);
        }
        hash.update(&block[..read]);
        offset += read as u64;
    }
    let after = file.metadata().map_err(|_| 4)?;
    if before.len() != after.len()
        || before.modified().map_err(|_| 4)? != after.modified().map_err(|_| 4)?
    {
        return Err(4);
    }
    Ok(hash.finalize().into())
}
/// Hash `length` caller-owned bytes in memory: the same SHA256 as hashing a file of those
/// bytes, without the spool round trip. Small compact-observation rows (the common case)
/// spent more time in per-row file syscalls than in hashing. Same status codes as the
/// file form: 3 limit, 5 panic, 6 output (null data with a nonzero length is 6 too).
///
/// # Safety
/// `data` addresses `length` readable bytes held unchanged for this call; output addresses
/// capacity writable bytes (exactly 32), exclusively held. No pointer is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_runtime_hash_bytes_v1(
    data: *const u8,
    length: u64,
    output: *mut u8,
    capacity: usize,
) -> i32 {
    if output.is_null() || capacity != 32 || (data.is_null() && length != 0) {
        return 6;
    }
    if length > MAX_BYTES || usize::try_from(length).is_err() {
        return 3;
    }
    let value = catch_unwind(AssertUnwindSafe(|| {
        let bytes: &[u8] = if length == 0 {
            &[]
        } else {
            // SAFETY: the caller's contract above: `length` readable, unchanging bytes.
            unsafe { std::slice::from_raw_parts(data, length as usize) }
        };
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        digest
    }));
    match value {
        Ok(bytes) => {
            // SAFETY: validated capacity plus the caller's exclusive output contract.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, 32) };
            0
        }
        Err(_) => 5,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_runtime_hash_abi() -> u32 {
    1
}

/// Hash exactly the complete regular file (<=16 GiB) with a fixed64KiB buffer.
/// The original descriptor is never closed. No path is searched or opened here.
/// Returns0 success,1 descriptor,2 nonregular,3 limit,4 IO/change,5 panic,6 output.
/// Failed calls leave output untouched. Host pre/post fstat, path and Windows
/// ChangeTime checks remain mandatory; this primitive does not authorize reuse.
///
/// # Safety
/// descriptor is a live readable POSIX fd or Windows HANDLE owned by the caller;
/// it must stay open throughout the call. output addresses capacity writable
/// bytes (exactly32), exclusively held for this call. No pointer is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_runtime_hash_file_v1(
    descriptor: usize,
    expected_size: u64,
    output: *mut u8,
    capacity: usize,
) -> i32 {
    if output.is_null() || capacity != 32 {
        return 6;
    }
    let value = catch_unwind(AssertUnwindSafe(|| digest(descriptor, expected_size)));
    match value {
        Ok(Ok(bytes)) => {
            // SAFETY: validated capacity plus the caller's exclusive output contract.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, 32);
            }
            0
        }
        Ok(Err(code)) => code,
        Err(_) => 5,
    }
}
