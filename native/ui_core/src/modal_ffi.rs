//! C ABI for the modal owner plan and release guards (modal ABI 1). See ROUTING.md.
//!
//! A separate ABI from route ABI 1 (`narwhal_ui_route_console`): that call is a frozen,
//! stateless 8-byte reply already in the packaging contract. The plan returns a
//! variable-length stage list and the guard is a stateful owner with a handle
//! lifetime, so each ABI can version independently without breaking the other.
use crate::routing::{
    plan, pointer_plan, Capture, CaptureStep, Field, FieldKey, FlyoutStep, Guarded, PointerPhase,
    PointerStage, ReleaseGuard, Stage, TextSource, Value, CONSOLE_SNAPSHOT_MASK, GUARD_CAPACITY,
    GUARD_NAME_LIMIT, PLAN_CAPACITY, POINTER_HIT_MASK, POINTER_PLAN_CAPACITY,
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

/// Owner snapshot bits accepted by [`narwhal_ui_modal_plan`] (EXIT_CONFIRM..GIZMO_DRAG).
pub const OWNER_MASK: u32 = (1 << 16) - 1;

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
        Capture::Gizmo => 7,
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

// --------------------------------------------------------------------------------
// Pointer plan ABI 1 (#365): left-press claim order, shell-chrome & pending menu
// --------------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn narwhal_ui_pointer_abi() -> u32 {
    1
}

/// Encode a [`PointerStage`] into a [`ModalStage`] (`{kind, detail}`).
///
/// Kinds:
///   0 PassThrough, 1 TitleReleaseGuard, 2 ClearLastTitleClick, 3 TitleDoubleClick,
///   4 ToolScrollDragMove, 5 ToolScrollDragEnd, 6 ToolScrollThumbPress, 7 ToolScrollTrackPage,
///   8 ScrollCategoryStrip (detail: bit0=down, bit1=horizontal),
///   9 ScrollToolBand (detail: bit0=down, bit1=horizontal),
///   10 ScrollLayerList (detail: bit0=down, bit1=horizontal),
///   11 ClearSidebarTooltip, 12 ChromeRightFlyout, 13 ChromeRightSidebar,
///   14 UpdateConsoleFocus (detail: bit0=focused),
///   15 ChromeViewportTab, 16 ChromePaneCorner, 17 ChromePaneTitleArrow, 18 ChromePaneTitle,
///   19 OpenPendingMenu, 20 TabStripWheel (detail: bit0=down), 21 ViewWheelPassThrough,
///   22 UnfocusLayerSearch, 23 OfferCommandBar, 24 OsnapPanel, 25 LeftHeader,
///   26 SidebarAction, 27 RightTab, 28 OfferAiPanel, 29 OfferBugPanel,
///   30 DisplayPanel, 31 PropertiesDetails, 32 LayerSearch, 33 LayerMenuButton,
///   34 LayerNewButton, 35 CommitLayerRename, 36 LayerRow, 37 ActivatePane,
///   38 OfferPointPick, 39 CompletionItem, 40 CompletionBox, 41 ViewportTab,
///   42 PaneTitle, 43 PaneCornerButton, 44 PaneTitleArrow, 45 OfferGumballRelocate,
///   46 OfferGumballBegin, 47 SelectionIdle, 48 SelectionCommand.
pub fn pointer_stage_code(stage: PointerStage) -> ModalStage {
    let scroll_detail =
        |down: bool, horizontal: bool| u32::from(down) | (u32::from(horizontal) << 1);
    let (kind, detail) = match stage {
        PointerStage::PassThrough => (0, 0),
        PointerStage::TitleReleaseGuard => (1, 0),
        PointerStage::ClearLastTitleClick => (2, 0),
        PointerStage::TitleDoubleClick => (3, 0),
        PointerStage::ToolScrollDragMove => (4, 0),
        PointerStage::ToolScrollDragEnd => (5, 0),
        PointerStage::ToolScrollThumbPress => (6, 0),
        PointerStage::ToolScrollTrackPage => (7, 0),
        PointerStage::ScrollCategoryStrip { down, horizontal } => {
            (8, scroll_detail(down, horizontal))
        }
        PointerStage::ScrollToolBand { down, horizontal } => (9, scroll_detail(down, horizontal)),
        PointerStage::ScrollLayerList { down, horizontal } => (10, scroll_detail(down, horizontal)),
        PointerStage::ClearSidebarTooltip => (11, 0),
        PointerStage::ChromeRightFlyout => (12, 0),
        PointerStage::ChromeRightSidebar => (13, 0),
        PointerStage::UpdateConsoleFocus { focused } => (14, u32::from(focused)),
        PointerStage::ChromeViewportTab => (15, 0),
        PointerStage::ChromePaneCorner => (16, 0),
        PointerStage::ChromePaneTitleArrow => (17, 0),
        PointerStage::ChromePaneTitle => (18, 0),
        PointerStage::OpenPendingMenu => (19, 0),
        PointerStage::TabStripWheel { down } => (20, u32::from(down)),
        PointerStage::ViewWheelPassThrough => (21, 0),
        PointerStage::UnfocusLayerSearch => (22, 0),
        PointerStage::OfferCommandBar => (23, 0),
        PointerStage::OsnapPanel => (24, 0),
        PointerStage::LeftHeader => (25, 0),
        PointerStage::SidebarAction => (26, 0),
        PointerStage::RightTab => (27, 0),
        PointerStage::OfferAiPanel => (28, 0),
        PointerStage::OfferBugPanel => (29, 0),
        PointerStage::DisplayPanel => (30, 0),
        PointerStage::PropertiesDetails => (31, 0),
        PointerStage::LayerSearch => (32, 0),
        PointerStage::LayerMenuButton => (33, 0),
        PointerStage::LayerNewButton => (34, 0),
        PointerStage::CommitLayerRename => (35, 0),
        PointerStage::LayerRow => (36, 0),
        PointerStage::ActivatePane => (37, 0),
        PointerStage::OfferPointPick => (38, 0),
        PointerStage::CompletionItem => (39, 0),
        PointerStage::CompletionBox => (40, 0),
        PointerStage::ViewportTab => (41, 0),
        PointerStage::PaneTitle => (42, 0),
        PointerStage::PaneCornerButton => (43, 0),
        PointerStage::PaneTitleArrow => (44, 0),
        PointerStage::OfferGumballRelocate => (45, 0),
        PointerStage::OfferGumballBegin => (46, 0),
        PointerStage::SelectionIdle => (47, 0),
        PointerStage::SelectionCommand => (48, 0),
        PointerStage::ViewCube => (49, 0),
        PointerStage::ViewGizmo => (50, 0),
    };
    ModalStage { kind, detail }
}

fn raw_span_is_valid<T>(ptr: *const T, len: usize, limit: usize) -> bool {
    if len > limit {
        return false;
    }
    if len == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<Option<(usize, usize)>> {
    if len == 0 {
        return Some(None);
    }
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some(Some((start, end)))
}

fn ranges_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some((a0, a1)), Some((b0, b1))) => a0 < b1 && b0 < a1,
        _ => false,
    }
}

/// Plan one pointer event for `phase` (0=TitleDoubleClick, 1=ShellChrome, 2=ModalPointer,
/// 3=ToolScroll). Writes `count` stages (1..=POINTER_PLAN_CAPACITY) in priority order,
/// ending in a terminal stage.
///
/// Status: 0 OK, 1 bad argument / alignment / aliasing / unknown bit / phase,
/// 3 capacity < POINTER_PLAN_CAPACITY (nothing written).
///
/// # Safety
/// Event buffers must be aligned and readable for their stated element counts;
/// `output` aligned and writable for `capacity` `ModalStage`s; `count` aligned and
/// writable for one `usize`; output buffers must not overlap each other or any input.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_pointer_plan(
    phase: u32,
    key: *const u8,
    key_len: usize,
    value: *const u8,
    value_len: usize,
    unicode: *const u32,
    unicode_len: usize,
    ascii: *const u32,
    ascii_len: usize,
    flags: u32,
    hits: u64,
    output: *mut ModalStage,
    capacity: usize,
    count: *mut usize,
) -> u32 {
    let Some(phase) = PointerPhase::from_u32(phase) else {
        return 1;
    };
    if hits & !POINTER_HIT_MASK != 0 {
        return 1;
    }
    if output.is_null()
        || count.is_null()
        || !(output as usize).is_multiple_of(std::mem::align_of::<ModalStage>())
        || !(count as usize).is_multiple_of(std::mem::align_of::<usize>())
    {
        return 1;
    }
    if capacity < POINTER_PLAN_CAPACITY {
        return 3;
    }
    if !raw_span_is_valid(output as *const ModalStage, capacity, usize::MAX)
        || !raw_span_is_valid(count as *const usize, 1, 1)
        || !raw_span_is_valid(key, key_len, NAME_LIMIT)
        || !raw_span_is_valid(value, value_len, NAME_LIMIT)
        || !raw_span_is_valid(unicode, unicode_len, 64)
        || !raw_span_is_valid(ascii, ascii_len, 64)
    {
        return 1;
    }
    let (Some(out_r), Some(cnt_r), Some(key_r), Some(val_r), Some(uni_r), Some(asc_r)) = (
        byte_range(output as *const ModalStage, capacity),
        byte_range(count as *const usize, 1),
        byte_range(key, key_len),
        byte_range(value, value_len),
        byte_range(unicode, unicode_len),
        byte_range(ascii, ascii_len),
    ) else {
        return 1;
    };
    if ranges_overlap(out_r, cnt_r)
        || [key_r, val_r, uni_r, asc_r]
            .into_iter()
            .any(|r| ranges_overlap(out_r, r) || ranges_overlap(cnt_r, r))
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
    let plan = pointer_plan(phase, &event, hits);
    for (i, stage) in plan.stages().iter().enumerate() {
        std::ptr::write(output.add(i), pointer_stage_code(*stage));
    }
    std::ptr::write(count, plan.stages().len());
    0
}
