//! C ABI for the modal owner plan and release guards (modal ABI 1). See ROUTING.md.
//!
//! A separate ABI from route ABI 1 (`narwhal_ui_route_console`): that call is a frozen,
//! stateless 8-byte reply already in the packaging contract. The plan returns a
//! variable-length stage list and the guard is a stateful owner with a handle
//! lifetime, so each ABI can version independently without breaking the other.
use crate::routing::{
    plan, Capture, CaptureStep, Field, FieldKey, FlyoutStep, Guarded, ReleaseGuard, Stage,
    TextSource, Value, CONSOLE_SNAPSHOT_MASK, GUARD_CAPACITY, GUARD_NAME_LIMIT, PLAN_CAPACITY,
};
use crate::routing_ffi::{event_from, slice, NAME_LIMIT};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

/// One planned stage: `kind` (see [`stage_code`]) and its `detail`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModalStage {
    pub kind: u32,
    pub detail: u32,
}

/// Owner snapshot bits accepted by [`narwhal_ui_modal_plan`] (EXIT_CONFIRM..PENDING_MENU).
pub const OWNER_MASK: u32 = (1 << 15) - 1;

#[no_mangle]
pub extern "C" fn narwhal_ui_modal_abi() -> u32 {
    1
}

fn field_code(f: Field) -> u32 {
    match f {
        Field::LayerRename => 0,
        Field::LayerSearch => 1,
        Field::AiChat => 2,
        Field::BugReport => 3,
        Field::PrintDialog => 4,
    }
}

fn key_code(k: FieldKey) -> u32 {
    use FieldKey as K;
    match k {
        K::Enter => 0,
        K::Submit => 1,
        K::Esc => 2,
        K::Tab => 3,
        K::Insert => 4,
        K::Back => 5,
        K::Delete => 6,
        K::Left => 7,
        K::Right => 8,
        K::Up => 9,
        K::Down => 10,
        K::Home => 11,
        K::End => 12,
        K::SelectAll => 13,
        K::Copy => 14,
        K::Cut => 15,
        K::Paste => 16,
        K::Char(TextSource::Unicode) => 17,
        K::Char(_) => 18,
        K::Swallow => 19,
    }
}

fn capture_code(c: Capture, s: CaptureStep) -> u32 {
    let c = match c {
        Capture::AiDrag => 0,
        Capture::BugDrag => 1,
        Capture::Gumball => 2,
        Capture::Relocate => 3,
        Capture::ControlPoint => 4,
        Capture::Trim => 5,
        Capture::Selection => 6,
    };
    let s = match s {
        CaptureStep::Move => 0,
        CaptureStep::End => 1,
        CaptureStep::AltPress => 2,
        CaptureStep::AltRelease => 3,
        CaptureStep::ShiftChange => 4,
        CaptureStep::Cancel => 5,
        CaptureStep::SwallowRelease => 6,
    };
    c << 8 | s
}

/// Stage kinds: 0 PassThrough, 1 CancelExit, 2 OfferPopups, 3 Field (field<<8|key),
/// 4 OfferLayerRow, 5 Flyout (0 close, 1 offer click), 6 OfferDockClick,
/// 7 Capture (capture<<8|step), 8 PrintMove, 9 PrintRelease, 10 OfferPrintPointer,
/// 11 Console (ConsoleAction), 12 OpenPendingMenu, 13 OfferPointer.
pub fn stage_code(stage: Stage) -> ModalStage {
    let (kind, detail) = match stage {
        Stage::PassThrough => (0, 0),
        Stage::CancelExit => (1, 0),
        Stage::OfferPopups => (2, 0),
        Stage::Field(f, k) => (3, field_code(f) << 8 | key_code(k)),
        Stage::OfferLayerRow => (4, 0),
        Stage::Flyout(FlyoutStep::Close) => (5, 0),
        Stage::Flyout(FlyoutStep::OfferClick) => (5, 1),
        Stage::OfferDockClick => (6, 0),
        Stage::Capture(c, s) => (7, capture_code(c, s)),
        Stage::PrintMove => (8, 0),
        Stage::PrintRelease => (9, 0),
        Stage::OfferPrintPointer => (10, 0),
        Stage::Console(a) => (11, a as u32),
        Stage::OpenPendingMenu => (12, 0),
        Stage::OfferPointer => (13, 0),
    };
    ModalStage { kind, detail }
}

/// Plan one event. Writes `count` stages (<= PLAN_CAPACITY) in order; the last one is
/// unconditional. Status 0 OK, 1 argument error (nothing written).
///
/// # Safety
/// Event arguments as `narwhal_ui_route_console`; `output` aligned and writable for
/// `capacity` stages, `count` for one `usize`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_modal_plan(
    key: *const u8,
    key_len: usize,
    value: *const u8,
    value_len: usize,
    unicode: *const u32,
    unicode_len: usize,
    ascii: *const u32,
    ascii_len: usize,
    flags: u32,
    owners: u32,
    console: u32,
    output: *mut ModalStage,
    capacity: usize,
    count: *mut usize,
) -> u32 {
    if output.is_null()
        || count.is_null()
        || capacity < PLAN_CAPACITY
        || owners & !OWNER_MASK != 0
        || console & !CONSOLE_SNAPSHOT_MASK != 0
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
    let p = plan(&event, owners, console);
    for (i, stage) in p.stages().iter().enumerate() {
        *output.add(i) = stage_code(*stage);
    }
    *count = p.stages().len();
    0
}

#[derive(Default)]
struct Guards {
    next: u64,
    owners: BTreeMap<u64, ReleaseGuard>,
}
static GUARDS: OnceLock<Mutex<Guards>> = OnceLock::new();

/// Bytes of a NUL-separated name list accepted by op 3.
pub const GUARD_LIST_LIMIT: usize = GUARD_CAPACITY * (GUARD_NAME_LIMIT + 1);

/// Release-guard owner operations. `out` receives the result:
/// * op 0 create (handle must be 0): out = new nonzero handle, never reused;
/// * op 1 destroy;
/// * op 2 filter(key, value): out = 1 swallow, 0 pass;
/// * op 3 adopt(names = NUL-separated pending guards; key/value = the in-flight
///   event or key_len 0 for none; flags bit0 = popup was open): out = len;
/// * op 4 clear; op 5 len: out = number of armed names.
///
/// Status 0 OK, 1 argument, 2 unknown handle, 3 capacity (no change), 4 poisoned.
///
/// # Safety
/// `key`/`value`/`names` readable for their lengths; `out` writable for one u64.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_modal_guard(
    handle: u64,
    op: u32,
    key: *const u8,
    key_len: usize,
    value: *const u8,
    value_len: usize,
    names: *const u8,
    names_len: usize,
    flags: u32,
    out: *mut u64,
) -> u32 {
    if out.is_null() || op > 5 || flags & !1 != 0 || (op != 3 && (names_len != 0 || flags != 0)) {
        return 1;
    }
    let (Some(key), Some(value), Some(names)) = (
        slice(key, key_len, NAME_LIMIT),
        slice(value, value_len, NAME_LIMIT),
        slice(names, names_len, GUARD_LIST_LIMIT),
    ) else {
        return 1;
    };
    if (op == 2 && key.is_empty())
        || (!matches!(op, 2 | 3) && (!key.is_empty() || !value.is_empty()))
    {
        return 1;
    }
    let Ok(mut g) = GUARDS.get_or_init(Default::default).lock() else {
        return 4;
    };
    if op == 0 {
        if handle != 0 {
            return 1;
        }
        g.next += 1;
        let h = g.next;
        g.owners.insert(h, ReleaseGuard::default());
        *out = h;
        return 0;
    }
    if op == 1 {
        return if g.owners.remove(&handle).is_some() {
            0
        } else {
            2
        };
    }
    let Some(guard) = g.owners.get_mut(&handle) else {
        return 2;
    };
    match op {
        2 => *out = u64::from(guard.filter(key, Value::parse(value)) == Guarded::Suppress),
        3 => {
            let pending: Vec<&[u8]> = if names.is_empty() {
                Vec::new()
            } else {
                names.split(|&b| b == 0).collect()
            };
            let event = (!key.is_empty()).then(|| (key, Value::parse(value), flags & 1 != 0));
            let mut next = guard.clone();
            if next.adopt(pending, event).is_err() {
                return 3; // all-or-nothing: an empty/over-long name or overflow
            }
            *guard = next;
            *out = guard.len() as u64;
        }
        4 => {
            guard.clear();
            *out = 0;
        }
        _ => *out = guard.len() as u64,
    }
    0
}
