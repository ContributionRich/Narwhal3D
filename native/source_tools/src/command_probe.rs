// SPDX-License-Identifier: GPL-3.0-or-later
//! A real Point command session driven through a built library's `nc_*` exports.
//!
//! Admission evidence for a staged or packaged application core: the library is loaded,
//! a Point session is created, `1,2,3` is typed and the reply is rendered as
//! `prompt|transition|effect_kind|(x, y, z)`. The record layouts mirror
//! `native/command_core/include/command_core.h` (ABI version 1).

use std::path::Path;

const NC_ABI_VERSION: u32 = 1;
const NC_COMMAND_POINT: u32 = 1;
const NC_INPUT_TEXT: u32 = 3;
const NC_OK: i32 = 0;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NcSession {
    slot: u32,
    generation: u32,
}

#[repr(C)]
struct NcText {
    text: *const u8,
    len: usize,
}

#[repr(C)]
struct NcContext {
    version: u32,
    size: u32,
    origin: [f64; 3],
    xaxis: [f64; 3],
    yaxis: [f64; 3],
    zaxis: [f64; 3],
    model_unit: *const u8,
    model_unit_len: usize,
    selection: *const NcText,
    selection_len: usize,
}

#[repr(C)]
struct NcSessionConfig {
    version: u32,
    size: u32,
    command: u32,
    reserved: u32,
    document_revision: u64,
    context: *const NcContext,
}

#[repr(C)]
struct NcSessionResult {
    status: i32,
    session: NcSession,
}

#[repr(C)]
struct NcInput {
    version: u32,
    size: u32,
    request: u64,
    document_revision: u64,
    kind: u32,
    reserved: u32,
    point: [f64; 3],
    text: *const u8,
    text_len: usize,
    context: *const NcContext,
}

#[repr(C)]
struct NcReply {
    version: u32,
    size: u32,
    request: u64,
    document_revision: u64,
    transition: u32,
    effect_kind: u32,
    flags: u32,
    reserved: u32,
    effect: u64,
    effect_revision: u64,
    point: [f64; 3],
    prompt: *mut u8,
    prompt_capacity: usize,
    prompt_len: usize,
    message: *mut u8,
    message_capacity: usize,
    message_len: usize,
}

impl NcReply {
    fn new(prompt: &mut [u8], message: &mut [u8]) -> Self {
        NcReply {
            version: NC_ABI_VERSION,
            size: std::mem::size_of::<NcReply>() as u32,
            request: 0,
            document_revision: 0,
            transition: 0,
            effect_kind: 0,
            flags: 0,
            reserved: 0,
            effect: 0,
            effect_revision: 0,
            point: [0.0; 3],
            prompt: prompt.as_mut_ptr(),
            prompt_capacity: prompt.len(),
            prompt_len: 0,
            message: message.as_mut_ptr(),
            message_capacity: message.len(),
            message_len: 0,
        }
    }
}

type Version = unsafe extern "C" fn() -> u32;
type Create = unsafe extern "C" fn(*const NcSessionConfig, *mut NcReply) -> NcSessionResult;
type Feed = unsafe extern "C" fn(NcSession, *const NcInput, *mut NcReply) -> i32;
type Destroy = unsafe extern "C" fn(NcSession) -> i32;

fn text(buffer: &[u8], len: usize) -> Result<String, String> {
    let bytes = buffer
        .get(..len)
        .ok_or_else(|| format!("reply length {len} exceeds its buffer"))?;
    String::from_utf8(bytes.to_vec()).map_err(|e| format!("reply is not UTF-8: {e}"))
}

/// Drive a Point session in `library` and render `prompt|transition|effect_kind|(x, y, z)`.
pub fn point_session(library: &Path) -> Result<String, String> {
    // SAFETY: the library is a built application core; every record below is laid out
    // exactly as `command_core.h` declares and outlives the call it is passed to.
    unsafe {
        let lib = libloading::Library::new(library)
            .map_err(|e| format!("cannot load {}: {e}", library.display()))?;
        let sym = |name: &[u8]| String::from_utf8_lossy(&name[..name.len() - 1]).into_owned();
        let version: libloading::Symbol<Version> = lib
            .get(b"nc_abi_version\0")
            .map_err(|e| format!("{}: {e}", sym(b"nc_abi_version\0")))?;
        let create: libloading::Symbol<Create> = lib
            .get(b"nc_session_create\0")
            .map_err(|e| format!("{}: {e}", sym(b"nc_session_create\0")))?;
        let feed: libloading::Symbol<Feed> = lib
            .get(b"nc_session_feed\0")
            .map_err(|e| format!("{}: {e}", sym(b"nc_session_feed\0")))?;
        let destroy: libloading::Symbol<Destroy> = lib
            .get(b"nc_session_destroy\0")
            .map_err(|e| format!("{}: {e}", sym(b"nc_session_destroy\0")))?;
        let abi = version();
        if abi != NC_ABI_VERSION {
            return Err(format!("command ABI {abi}, expected {NC_ABI_VERSION}"));
        }
        let unit = b"Millimeters";
        let context = NcContext {
            version: NC_ABI_VERSION,
            size: std::mem::size_of::<NcContext>() as u32,
            origin: [0.0; 3],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
            zaxis: [0.0, 0.0, 1.0],
            model_unit: unit.as_ptr(),
            model_unit_len: unit.len(),
            selection: std::ptr::null(),
            selection_len: 0,
        };
        let config = NcSessionConfig {
            version: NC_ABI_VERSION,
            size: std::mem::size_of::<NcSessionConfig>() as u32,
            command: NC_COMMAND_POINT,
            reserved: 0,
            document_revision: 0,
            context: &context,
        };
        let (mut prompt, mut message) = (vec![0u8; 4096], vec![0u8; 4096]);
        let mut first = NcReply::new(&mut prompt, &mut message);
        let created = create(&config, &mut first);
        if created.status != NC_OK {
            return Err(format!("nc_session_create status {}", created.status));
        }
        let first_prompt = text(&prompt, first.prompt_len);
        let typed = b"1,2,3";
        let input = NcInput {
            version: NC_ABI_VERSION,
            size: std::mem::size_of::<NcInput>() as u32,
            request: 1,
            document_revision: 0,
            kind: NC_INPUT_TEXT,
            reserved: 0,
            point: [0.0; 3],
            text: typed.as_ptr(),
            text_len: typed.len(),
            context: &context,
        };
        let (mut prompt2, mut message2) = (vec![0u8; 4096], vec![0u8; 4096]);
        let mut reply = NcReply::new(&mut prompt2, &mut message2);
        let status = feed(created.session, &input, &mut reply);
        destroy(created.session);
        if status != NC_OK {
            return Err(format!("nc_session_feed status {status}"));
        }
        let [x, y, z] = reply.point;
        Ok(format!(
            "{}|{}|{}|({x:?}, {y:?}, {z:?})",
            first_prompt?, reply.transition, reply.effect_kind
        ))
    }
}
