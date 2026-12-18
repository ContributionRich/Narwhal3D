//! C ABI for the command catalog (#204), additive to ABI 1.
//!
//! One process-wide catalog, built on first use as "no adapter, every late provider
//! loaded" and rebuilt by `nc_catalog_configure`. Every call copies its result out;
//! no caller pointer is retained and no panic crosses the boundary.
use crate::catalog::{Catalog, Entry, Executor, HostFacts, Provider, LATE};
use crate::{header_ok, CAPACITY, FAILED, MALFORMED, OK};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

/// The name matched nothing (resolve) or is not an alias (alias).
pub const NOT_FOUND: i32 = 12;

pub const EXECUTOR_NATIVE: u32 = 1;
pub const EXECUTOR_HOST: u32 = 2;
pub const EXECUTOR_UNAVAILABLE: u32 = 3;

/// Provider ids: 0 is the base registry (`commands.py`), 1-8 the late modules.
pub const PROVIDER_IMPORT: u32 = 1;
pub const PROVIDER_SOLID: u32 = 2;
pub const PROVIDER_SURFACE: u32 = 3;
pub const PROVIDER_FILE: u32 = 4;
pub const PROVIDER_PRINT: u32 = 5;
pub const PROVIDER_EXPORT: u32 = 6;
pub const PROVIDER_DISPLAY: u32 = 7;
pub const PROVIDER_LAYER: u32 = 8;
/// Capacity of `CatalogConfig::providers`.
pub const LATE_PROVIDERS: usize = 8;

fn id(provider: Provider) -> u32 {
    match provider {
        Provider::Commands => 0,
        Provider::Import => PROVIDER_IMPORT,
        Provider::Solid => PROVIDER_SOLID,
        Provider::Surface => PROVIDER_SURFACE,
        Provider::File => PROVIDER_FILE,
        Provider::Print => PROVIDER_PRINT,
        Provider::Export => PROVIDER_EXPORT,
        Provider::Display => PROVIDER_DISPLAY,
        Provider::Layer => PROVIDER_LAYER,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CatalogConfig {
    pub version: u32,
    pub size: u32,
    /// 0 or 1: the host's native document adapter is enabled.
    pub document_adapter: u32,
    /// How many of `providers` are meaningful.
    pub provider_count: u32,
    /// `PROVIDER_*` ids of the late modules that loaded, in the order they
    /// registered. Each at most once; unlisted ones are unavailable.
    pub providers: [u8; LATE_PROVIDERS],
}

/// Out: one catalog entry. `provider` is the provider's id (0 for `commands.py`),
/// `command` the `NC_COMMAND_*` id when `executor` is native, else 0. `reason` is
/// non-empty only for an unavailable entry.
#[repr(C)]
pub struct CatalogEntry {
    pub version: u32,
    pub size: u32,
    pub index: u32,
    pub executor: u32,
    pub command: u32,
    pub provider: u32,
    pub key: *mut u8,
    pub key_capacity: usize,
    pub key_len: usize,
    pub name: *mut u8,
    pub name_capacity: usize,
    pub name_len: usize,
    pub reason: *mut u8,
    pub reason_capacity: usize,
    pub reason_len: usize,
}

/// Out: one alias. `prefix` is the macro prefix codepoint (0 when none).
/// `options` is `AppState.alias_inline_options` (empty unless implemented);
/// `message` is `AppState.alias_message` (empty when implemented).
#[repr(C)]
pub struct CatalogAlias {
    pub version: u32,
    pub size: u32,
    pub implemented: u32,
    pub prefix: u32,
    pub options: *mut u8,
    pub options_capacity: usize,
    pub options_len: usize,
    pub message: *mut u8,
    pub message_capacity: usize,
    pub message_len: usize,
}

static CATALOG: Mutex<Option<Catalog>> = Mutex::new(None);

pub(crate) fn with_catalog(f: impl FnOnce(&mut Option<Catalog>) -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(|| match CATALOG.lock() {
        Ok(mut guard) => {
            if guard.is_none() {
                *guard = Some(Catalog::build(&HostFacts::default()));
            }
            f(&mut guard)
        }
        Err(_) => FAILED,
    }))
    .unwrap_or(FAILED)
}

/// Copy several texts into caller buffers, all or nothing. On CAPACITY every
/// length is written and nothing is copied.
pub(crate) fn copy_out(fields: &mut [(*mut u8, usize, &mut usize, &[u8])]) -> i32 {
    if fields
        .iter()
        .any(|(ptr, cap, _, _)| ptr.is_null() && *cap != 0)
    {
        return MALFORMED;
    }
    let short = fields.iter().any(|(_, cap, _, text)| text.len() > *cap);
    for (ptr, _, len, text) in fields.iter_mut() {
        **len = text.len();
        if !short && !text.is_empty() {
            // SAFETY: capacity checked above; the caller guarantees the buffer.
            unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), *ptr, text.len()) };
        }
    }
    if short {
        CAPACITY
    } else {
        OK
    }
}

fn write_entry(out: &mut CatalogEntry, index: usize, entry: &Entry) -> i32 {
    let (executor, command, reason) = match &entry.executor {
        Executor::Native(id) => (EXECUTOR_NATIVE, *id as u32, ""),
        Executor::HostCompatibility => (EXECUTOR_HOST, 0, ""),
        Executor::Unavailable(reason) => (EXECUTOR_UNAVAILABLE, 0, reason.as_str()),
    };
    let status = copy_out(&mut [
        (
            out.key,
            out.key_capacity,
            &mut out.key_len,
            entry.key.as_bytes(),
        ),
        (
            out.name,
            out.name_capacity,
            &mut out.name_len,
            entry.name.as_bytes(),
        ),
        (
            out.reason,
            out.reason_capacity,
            &mut out.reason_len,
            reason.as_bytes(),
        ),
    ]);
    if status == OK {
        out.index = index as u32;
        out.executor = executor;
        out.command = command;
        out.provider = id(entry.provider);
    }
    status
}

/// # Safety
/// `ptr` must be null with `len == 0`, or valid for `len` bytes.
pub(crate) unsafe fn typed<'a>(ptr: *const u8, len: usize) -> Result<&'a str, i32> {
    if len == 0 {
        return Ok("");
    }
    if ptr.is_null() {
        return Err(MALFORMED);
    }
    std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).map_err(|_| MALFORMED)
}

unsafe fn entry_record<'a>(out: *mut CatalogEntry) -> Result<&'a mut CatalogEntry, i32> {
    let record = out.as_mut().ok_or(MALFORMED)?;
    header_ok(
        record.version,
        record.size,
        std::mem::size_of::<CatalogEntry>(),
    )?;
    Ok(record)
}

/// Rebuild the catalog from host facts. An unknown or repeated provider id, a count
/// above the capacity, nonzero unused slots or a non-boolean adapter flag are
/// MALFORMED and leave the previous catalog in place.
///
/// # Safety
/// `config` must be null or point to a readable `CatalogConfig`.
#[no_mangle]
pub unsafe extern "C" fn nc_catalog_configure(config: *const CatalogConfig) -> i32 {
    let Some(c) = config.as_ref().copied() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(c.version, c.size, std::mem::size_of::<CatalogConfig>()) {
        return status;
    }
    let count = c.provider_count as usize;
    if c.document_adapter > 1
        || count > LATE_PROVIDERS
        || c.providers[count..].iter().any(|b| *b != 0)
    {
        return MALFORMED;
    }
    let mut loaded: Vec<Provider> = Vec::with_capacity(count);
    for raw in &c.providers[..count] {
        match LATE.iter().find(|(p, _)| id(*p) == u32::from(*raw)) {
            Some((p, _)) if !loaded.contains(p) => loaded.push(*p),
            _ => return MALFORMED,
        }
    }
    let facts = HostFacts {
        document_adapter: c.document_adapter == 1,
        failed_providers: LATE
            .iter()
            .filter(|(p, _)| !loaded.contains(p))
            .map(|(p, _)| (*p, format!("the {} module did not load", p.module())))
            .collect(),
        late_order: loaded,
        // The C ABI host (Blender) still runs its compatibility PolylineCmd.
        native_polyline: false,
    };
    with_catalog(|slot| {
        *slot = Some(Catalog::build(&facts));
        OK
    })
}

/// Number of catalog entries.
#[no_mangle]
pub extern "C" fn nc_catalog_count() -> u32 {
    let mut count = 0u32;
    let status = with_catalog(|slot| {
        count = slot.as_ref().map_or(0, |c| c.entries().len() as u32);
        OK
    });
    if status == OK {
        count
    } else {
        0
    }
}

/// The entry at `index` in registry order. NC_NOT_FOUND past the end.
///
/// # Safety
/// `out` must be null or a writable `CatalogEntry` whose buffers are writable.
#[no_mangle]
pub unsafe extern "C" fn nc_catalog_entry(index: u32, out: *mut CatalogEntry) -> i32 {
    let record = match entry_record(out) {
        Ok(record) => record,
        Err(status) => return status,
    };
    with_catalog(
        |slot| match slot.as_ref().and_then(|c| c.entries().get(index as usize)) {
            Some(entry) => write_entry(record, index as usize, entry),
            None => NOT_FOUND,
        },
    )
}

/// `AppState.resolve_command`: exact name, implemented alias, best prefix, single
/// fuzzy match. NC_NOT_FOUND when nothing (or an ambiguous fuzzy set) matches.
/// An unavailable entry IS returned, with its reason; the host must refuse it.
///
/// # Safety
/// `name` must be null with `len == 0` or readable for `len` bytes; `out` as for
/// `nc_catalog_entry`.
#[no_mangle]
pub unsafe extern "C" fn nc_catalog_resolve(
    name: *const u8,
    len: usize,
    out: *mut CatalogEntry,
) -> i32 {
    let record = match entry_record(out) {
        Ok(record) => record,
        Err(status) => return status,
    };
    let text = match typed(name, len) {
        Ok(text) => text,
        Err(status) => return status,
    };
    with_catalog(|slot| {
        let catalog = slot.as_ref().expect("built by with_catalog");
        match catalog.resolve(text) {
            Some(entry) => {
                let index = catalog.entries().iter().position(|e| e.key == entry.key);
                write_entry(
                    record,
                    index.expect("resolved entries are catalogued"),
                    entry,
                )
            }
            None => NOT_FOUND,
        }
    })
}

/// The default alias `name` resolves to (`alias_table.resolve_alias(name.strip().lower())`),
/// or NC_NOT_FOUND.
///
/// # Safety
/// `name` as for `nc_catalog_resolve`; `out` must be null or a writable
/// `CatalogAlias` whose buffers are writable.
#[no_mangle]
pub unsafe extern "C" fn nc_catalog_alias(
    name: *const u8,
    len: usize,
    out: *mut CatalogAlias,
) -> i32 {
    let Some(record) = out.as_mut() else {
        return MALFORMED;
    };
    if let Err(status) = header_ok(
        record.version,
        record.size,
        std::mem::size_of::<CatalogAlias>(),
    ) {
        return status;
    }
    let text = match typed(name, len) {
        Ok(text) => text,
        Err(status) => return status,
    };
    with_catalog(|slot| {
        let catalog = slot.as_ref().expect("built by with_catalog");
        let Some(alias) = catalog.resolve_alias(&crate::protocol::strip(text).to_lowercase())
        else {
            return NOT_FOUND;
        };
        let implemented = catalog.alias_implemented(alias);
        let prefix = alias
            .prefix
            .as_deref()
            .and_then(|p| p.chars().next())
            .map_or(0, u32::from);
        let options = catalog.alias_inline_options(text);
        let message = catalog.alias_message(text).unwrap_or_default();
        let status = copy_out(&mut [
            (
                record.options,
                record.options_capacity,
                &mut record.options_len,
                options.as_bytes(),
            ),
            (
                record.message,
                record.message_capacity,
                &mut record.message_len,
                message.as_bytes(),
            ),
        ]);
        if status == OK {
            record.implemented = u32::from(implemented);
            record.prefix = prefix;
        }
        status
    })
}
