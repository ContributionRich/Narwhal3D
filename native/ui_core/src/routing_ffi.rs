//! C ABI for the command-line route (routing ABI 1). See ROUTING.md.
use crate::routing::{console_route, Event, Key, Text, TextSource, Value, CONSOLE_SNAPSHOT_MASK};

/// Fixed 8-byte reply: `action` is a [`crate::routing::ConsoleAction`] code.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RouteReply {
    pub action: u32,
    /// bit0 extend selection, bit1 text from `unicode`, bit2 text from `ascii`,
    /// bit3 Shift held on Submit.
    pub flags: u32,
}

pub const REPLY_SELECT: u32 = 1;
pub const REPLY_UNICODE: u32 = 2;
pub const REPLY_ASCII: u32 = 4;
pub const REPLY_SHIFT: u32 = 8;
/// Event flag bits beyond the modifier/repeat bits: Unicode 16 printable table.
pub const EVENT_UNICODE16: u32 = 32;
const EVENT_MASK: u32 = 63;
pub(crate) const NAME_LIMIT: usize = 64;
const TEXT_LIMIT: usize = 64;

#[no_mangle]
pub extern "C" fn narwhal_ui_route_abi() -> u32 {
    1
}

pub(crate) unsafe fn slice<'a, T>(ptr: *const T, len: usize, limit: usize) -> Option<&'a [T]> {
    if len > limit || (len != 0 && ptr.is_null()) {
        return None;
    }
    Some(if len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len)
    })
}

/// Route one Blender event for the command line. Status 0 success, 1 argument error
/// (nothing written). Pure: no registry, allocation or callback.
///
/// # Safety
/// Each nonnull pointer must be aligned and readable for its stated length (`key`,
/// `value` bytes; `unicode`, `ascii` u32 code points); `output` must be aligned and
/// writable for one `RouteReply`. Buffers are borrowed only for the call.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_route_console(
    key: *const u8,
    key_len: usize,
    value: *const u8,
    value_len: usize,
    unicode: *const u32,
    unicode_len: usize,
    ascii: *const u32,
    ascii_len: usize,
    flags: u32,
    snapshot: u32,
    output: *mut RouteReply,
    output_bytes: usize,
) -> u32 {
    if output.is_null()
        || output_bytes != std::mem::size_of::<RouteReply>()
        || snapshot & !CONSOLE_SNAPSHOT_MASK != 0
    {
        return 1;
    }
    let Some(event) = event_from(
        key,
        key_len,
        value,
        value_len,
        unicode,
        unicode_len,
        ascii,
        ascii_len,
        flags,
    ) else {
        return 1;
    };
    *output = encode(console_route(&event, snapshot));
    0
}

/// Validate and normalize one borrowed Blender event snapshot (shared by route and
/// modal ABIs). `None` on any argument error.
///
/// # Safety
/// As [`narwhal_ui_route_console`] for the event arguments.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn event_from(
    key: *const u8,
    key_len: usize,
    value: *const u8,
    value_len: usize,
    unicode: *const u32,
    unicode_len: usize,
    ascii: *const u32,
    ascii_len: usize,
    flags: u32,
) -> Option<Event> {
    if flags & !EVENT_MASK != 0 {
        return None;
    }
    let key = slice(key, key_len, NAME_LIMIT)?;
    let value = slice(value, value_len, NAME_LIMIT)?;
    let unicode = slice(unicode, unicode_len, TEXT_LIMIT)?;
    let ascii = slice(ascii, ascii_len, TEXT_LIMIT)?;
    if key.is_empty() || unicode.iter().chain(ascii).any(|&c| c > 0x10_ffff) {
        return None;
    }
    let unicode16 = flags & EVENT_UNICODE16 != 0;
    Some(Event {
        key: Key::parse(key),
        value: Value::parse(value),
        mods: flags & !EVENT_UNICODE16,
        unicode: Text::classify(unicode, unicode16),
        ascii: Text::classify(ascii, unicode16),
    })
}

pub fn encode(route: crate::routing::ConsoleRoute) -> RouteReply {
    RouteReply {
        action: route.action as u32,
        flags: (u32::from(route.select) * REPLY_SELECT)
            | match route.text {
                TextSource::None => 0,
                TextSource::Unicode => REPLY_UNICODE,
                TextSource::Ascii => REPLY_ASCII,
            }
            | (u32::from(route.shift) * REPLY_SHIFT),
    }
}
