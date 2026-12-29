//! Trace tests for the #211 routing policy. Each expectation is the MEASURED behaviour
//! of the Python branch it cites (narwhal3d/ui.py, shell_input.py at fe355b0e).
use crate::routing::*;
use crate::routing_ffi::{narwhal_ui_route_abi, narwhal_ui_route_console, RouteReply};
use std::time::Instant;
use ConsoleAction as A;

/// Build an event through the C ABI exactly as shell_input.route does.
fn ffi(
    key: &str,
    value: &str,
    unicode: &str,
    ascii: &str,
    flags: u32,
    bits: u32,
) -> (u32, RouteReply) {
    let u: Vec<u32> = unicode.chars().map(u32::from).collect();
    let a: Vec<u32> = ascii.chars().map(u32::from).collect();
    let mut out = RouteReply::default();
    let rc = unsafe {
        narwhal_ui_route_console(
            key.as_ptr(),
            key.len(),
            value.as_ptr(),
            value.len(),
            u.as_ptr(),
            u.len(),
            a.as_ptr(),
            a.len(),
            flags,
            bits,
            &mut out,
            std::mem::size_of::<RouteReply>(),
        )
    };
    (rc, out)
}

fn route(key: &str, value: &str, unicode: &str, ascii: &str, flags: u32, bits: u32) -> RouteReply {
    let (rc, out) = ffi(key, value, unicode, ascii, flags, bits);
    assert_eq!(rc, 0, "{key} {value}");
    out
}

fn act(key: &str, unicode: &str, flags: u32, bits: u32) -> u32 {
    route(key, "PRESS", unicode, "", flags, bits).action
}

const TAIL: u32 = CONSOLE_TAIL;
const IDLE_WITH_LAST: u32 = CONSOLE_LAST_COMMAND;

#[test]
fn abi_and_argument_rejection() {
    assert_eq!(narwhal_ui_route_abi(), 1);
    assert_eq!(std::mem::size_of::<RouteReply>(), 8);
    let bad = |rc: u32| assert_eq!(rc, 1);
    bad(ffi("A", "PRESS", "", "", 64, 0).0); // unknown event flag
    bad(ffi("A", "PRESS", "", "", 0, 64).0); // unknown snapshot bit
    bad(ffi("", "PRESS", "", "", 0, 0).0); // empty key
    bad(ffi(&"K".repeat(65), "PRESS", "", "", 0, 0).0); // key bound
    bad(ffi("A", "PRESS", &"a".repeat(65), "", 0, 0).0); // text bound
    let mut out = RouteReply {
        action: 77,
        flags: 77,
    };
    let big = [0x11_0000u32];
    let rc = unsafe {
        narwhal_ui_route_console(
            b"A".as_ptr(),
            1,
            b"PRESS".as_ptr(),
            5,
            big.as_ptr(),
            1,
            std::ptr::null(),
            0,
            0,
            0,
            &mut out,
            8,
        )
    };
    assert_eq!(
        (rc, out.action, out.flags),
        (1, 77, 77),
        "invalid code point writes nothing"
    );
    let rc = unsafe {
        narwhal_ui_route_console(
            b"A".as_ptr(),
            1,
            b"PRESS".as_ptr(),
            5,
            std::ptr::null(),
            3,
            std::ptr::null(),
            0,
            0,
            0,
            &mut out,
            8,
        )
    };
    assert_eq!(rc, 1, "null text with nonzero length");
    let rc = unsafe {
        narwhal_ui_route_console(
            b"A".as_ptr(),
            1,
            b"PRESS".as_ptr(),
            5,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            0,
            &mut out,
            7,
        )
    };
    assert_eq!(rc, 1, "reply size");
    let rc = unsafe {
        narwhal_ui_route_console(
            b"A".as_ptr(),
            1,
            b"PRESS".as_ptr(),
            5,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            0,
            std::ptr::null_mut(),
            8,
        )
    };
    assert_eq!(rc, 1, "null reply");
}

#[test]
fn enter_submits_on_any_press_including_repeat_and_modifiers() {
    // ui.py:9422 tests only type/value: a held Enter re-submits; Ctrl/Alt do not filter.
    for flags in [0, CTRL, ALT, OSKEY, REPEAT, CTRL | SHIFT | REPEAT] {
        let r = route("RET", "PRESS", "", "\r", flags, 0);
        assert_eq!(r.action, A::Submit as u32, "flags {flags}");
        assert_eq!(
            r.flags & 8 != 0,
            flags & SHIFT != 0,
            "shift echo for gumball reverse"
        );
    }
    assert_eq!(act("RET", "", SHIFT, 0), A::Submit as u32);
    assert_eq!(route("RET", "PRESS", "", "", SHIFT, 0).flags, 8);
    assert_eq!(
        route("RET", "RELEASE", "", "", 0, 0).action,
        A::PassThrough as u32
    );
    // NUMPAD_ENTER is not the submit branch; shell_input declines it -> pass-through.
    assert_eq!(act("NUMPAD_ENTER", "", 0, 0), A::PassThrough as u32);
    assert_eq!(
        act("NUMPAD_ENTER", "", 0, CONSOLE_FOCUSED | CONSOLE_HAS_TEXT),
        A::PassThrough as u32
    );
}

#[test]
fn space_repeats_only_on_idle_blank_line_with_history() {
    // ui.py:9124 `_repeat_last_from_space` table (also public_ui_report.py:234).
    assert_eq!(act("SPACE", " ", 0, IDLE_WITH_LAST), A::RepeatLast as u32);
    assert_eq!(
        act("SPACE", " ", REPEAT, IDLE_WITH_LAST),
        A::RepeatLast as u32,
        "held Space"
    );
    assert_eq!(
        act("SPACE", " ", CTRL, IDLE_WITH_LAST),
        A::RepeatLast as u32,
        "no modifier filter"
    );
    // whitespace-only text is blank (strip()), so it still repeats
    assert_eq!(
        act("SPACE", " ", 0, IDLE_WITH_LAST | CONSOLE_HAS_TEXT),
        A::RepeatLast as u32
    );
    // typing / mid-command / no history: Space is typed instead
    for bits in [
        IDLE_WITH_LAST | CONSOLE_HAS_TEXT | CONSOLE_NONBLANK,
        IDLE_WITH_LAST | CONSOLE_ACTIVE_COMMAND,
        0,
    ] {
        let r = route("SPACE", "PRESS", " ", " ", 0, bits);
        assert_eq!((r.action, r.flags), (A::Insert as u32, 2), "bits {bits}");
    }
    assert_eq!(
        route("SPACE", "RELEASE", " ", " ", 0, IDLE_WITH_LAST).action,
        0
    );
}

#[test]
fn escape_and_tab_are_head_presses_only() {
    for flags in [0, CTRL, SHIFT | REPEAT] {
        assert_eq!(act("ESC", "", flags, 0), A::Escape as u32); // ui.py:9473
        assert_eq!(act("TAB", "\t", flags, 0), A::Tab as u32); // ui.py:9504
    }
    for key in ["ESC", "TAB"] {
        assert_eq!(
            route(key, "RELEASE", "", "", 0, 0).action,
            A::PassThrough as u32
        );
    }
}

#[test]
fn reserved_keys_never_type_even_with_printable_payload() {
    // shell_input.py:52 reserves these before reading text (test_shell_input.py mirror).
    let focused = TAIL | CONSOLE_FOCUSED | CONSOLE_HAS_TEXT;
    for (key, want) in [
        ("RET", A::PassThrough),
        ("NUMPAD_ENTER", A::PassThrough),
        ("TAB", A::PassThrough),
        ("ESC", A::PassThrough),
        ("UP_ARROW", A::Up),
        ("DOWN_ARROW", A::Down),
    ] {
        for flags in [0, CTRL] {
            assert_eq!(
                route(key, "PRESS", "x", "", flags, focused).action,
                want as u32,
                "{key}"
            );
        }
    }
}

#[test]
fn tail_stage_never_replays_head_actions() {
    // The tail (ui.py:10224+) runs after the head branches; it must not resubmit.
    for key in ["RET", "ESC", "TAB", "NUMPAD_ENTER"] {
        assert_eq!(
            act(key, "", 0, TAIL | IDLE_WITH_LAST),
            A::PassThrough as u32,
            "{key}"
        );
    }
    let r = route("SPACE", "PRESS", " ", " ", 0, TAIL | IDLE_WITH_LAST);
    assert_eq!((r.action, r.flags), (A::Insert as u32, 2));
}

#[test]
fn field_editing_matches_shell_input() {
    let focused = TAIL | CONSOLE_FOCUSED;
    let sel = |key, flags| route(key, "PRESS", "", "", flags, focused);
    for (key, action) in [
        ("LEFT_ARROW", A::Left),
        ("RIGHT_ARROW", A::Right),
        ("HOME", A::Home),
        ("END", A::End),
    ] {
        assert_eq!(
            sel(key, 0),
            RouteReply {
                action: action as u32,
                flags: 0
            }
        );
        assert_eq!(
            sel(key, SHIFT),
            RouteReply {
                action: action as u32,
                flags: 1
            }
        );
        assert_eq!(
            sel(key, SHIFT | REPEAT),
            RouteReply {
                action: action as u32,
                flags: 1
            }
        );
    }
    assert_eq!(sel("BACK_SPACE", 0).action, A::Backspace as u32);
    assert_eq!(
        sel("BACK_SPACE", SHIFT),
        RouteReply {
            action: A::Backspace as u32,
            flags: 0
        }
    );
    assert_eq!(sel("DEL", 0).action, A::Delete as u32);
    for (key, action) in [
        ("A", A::SelectAll),
        ("C", A::Copy),
        ("X", A::Cut),
        ("V", A::Paste),
    ] {
        assert_eq!(
            route(key, "PRESS", "a", "a", CTRL, focused).action,
            action as u32
        );
    }
    // Unicode wins; ASCII only when unicode is empty (shell_input.py:84).
    assert_eq!(
        route("E", "PRESS", "é猫", "e", 0, focused),
        RouteReply {
            action: 15,
            flags: 2
        }
    );
    assert_eq!(
        route("ONE", "PRESS", "", "!", 0, focused),
        RouteReply {
            action: 15,
            flags: 4
        }
    );
    // Non-empty control unicode is NOT replaced by printable ASCII in the editor ...
    let r = route("K", "PRESS", "\u{1}", "k", 0, focused);
    // ... but the tail's ascii-append branch (ui.py:10300) then types the ASCII at the end.
    assert_eq!(
        r,
        RouteReply {
            action: A::AppendAscii as u32,
            flags: 4
        }
    );
    // held keys type (Blender repeats are PRESS + is_repeat)
    assert_eq!(
        route("A", "PRESS", "a", "a", REPEAT, focused).action,
        A::Insert as u32
    );
    // releases, controls, unknown keys do not edit
    for (key, value, u) in [
        ("A", "RELEASE", "a"),
        ("F1", "PRESS", ""),
        ("MOUSEMOVE", "NOTHING", ""),
        ("A", "PRESS", "\n"),
        ("A", "PRESS", "\t"),
    ] {
        assert_eq!(
            route(key, value, u, "", 0, focused).action,
            A::PassThrough as u32,
            "{key} {u:?}"
        );
    }
}

#[test]
fn alt_and_os_key_never_edit_but_os_key_reaches_ascii_append() {
    for key in ["A", "C", "X", "V", "LEFT_ARROW"] {
        assert_eq!(
            route(key, "PRESS", "x", "", ALT, TAIL | CONSOLE_FOCUSED).action,
            0,
            "{key}"
        );
        assert_eq!(
            route(key, "PRESS", "x", "", OSKEY, TAIL | CONSOLE_FOCUSED).action,
            0,
            "{key}"
        );
    }
    // MEASURED quirk: shell_input declines OSKEY, ui.py:10300 only excludes Ctrl/Alt.
    assert_eq!(
        route("A", "PRESS", "a", "a", OSKEY, TAIL).action,
        A::AppendAscii as u32
    );
    assert_eq!(
        route("A", "PRESS", "a", "a", ALT, TAIL).action,
        A::PassThrough as u32
    );
    // Alt+Backspace falls to the trim-last branch (ui.py:10273 has no modifier test).
    assert_eq!(
        route("BACK_SPACE", "PRESS", "", "", ALT, TAIL).action,
        A::TrimLast as u32
    );
}

#[test]
fn unfocused_ctrl_and_empty_delete_belong_to_the_document() {
    // ui.py:10226 gate.
    for key in ["A", "C", "X", "V"] {
        assert_eq!(
            route(key, "PRESS", "", "", CTRL, TAIL | CONSOLE_HAS_TEXT).action,
            0,
            "{key}"
        );
    }
    assert_eq!(
        act("DEL", "", 0, TAIL),
        A::PassThrough as u32,
        "empty unfocused Delete"
    );
    assert_eq!(act("DEL", "", 0, TAIL | CONSOLE_HAS_TEXT), A::Delete as u32);
    assert_eq!(act("DEL", "", 0, TAIL | CONSOLE_FOCUSED), A::Delete as u32);
    // Ctrl+Backspace: gate skipped (or field declines) -> drop LAST character.
    for bits in [TAIL, TAIL | CONSOLE_FOCUSED] {
        assert_eq!(act("BACK_SPACE", "", CTRL, bits), A::TrimLast as u32);
    }
}

#[test]
fn up_down_undo_redo() {
    for bits in [TAIL, TAIL | CONSOLE_FOCUSED, TAIL | CONSOLE_ACTIVE_COMMAND] {
        assert_eq!(act("UP_ARROW", "", 0, bits), A::Up as u32);
        assert_eq!(act("DOWN_ARROW", "", SHIFT | REPEAT, bits), A::Down as u32);
        assert_eq!(act("Z", "", CTRL, bits), A::Undo as u32);
        assert_eq!(act("Z", "", CTRL | SHIFT, bits), A::Redo as u32);
        assert_eq!(act("Y", "", CTRL, bits), A::Redo as u32);
    }
    assert_eq!(route("UP_ARROW", "RELEASE", "", "", 0, TAIL).action, 0);
    assert_eq!(
        route("Z", "PRESS", "z", "z", 0, TAIL).action,
        A::Insert as u32
    );
}

#[test]
fn printable_classification_uses_python_tables() {
    // U+0378 is unassigned (not printable) in 15.1 and 16.0; U+1C89 is new in 16.0.
    let r15 = route("K", "PRESS", "\u{1C89}", "", 0, TAIL | CONSOLE_FOCUSED);
    let r16 = route("K", "PRESS", "\u{1C89}", "", 32, TAIL | CONSOLE_FOCUSED);
    assert_eq!((r15.action, r16.action), (0, A::Insert as u32));
    assert_eq!(
        route("K", "PRESS", "\u{378}", "", 32, TAIL | CONSOLE_FOCUSED).action,
        0
    );
}

#[test]
fn field_keys_match_each_focused_handler() {
    use FieldKey as K;
    let p = Event::press;
    let txt = |key, u, a| Event::press(key).text(u, a);
    use Text::{Absent as N, Control as Ctl, Printable as P};
    // ui.py:9222 layer rename
    assert_eq!(field_key(Field::LayerRename, &p(Key::Tab)), Some(K::Tab));
    assert_eq!(
        field_key(Field::LayerRename, &p(Key::Insert)),
        Some(K::Insert)
    );
    assert_eq!(
        field_key(Field::LayerRename, &p(Key::NumpadEnter)),
        Some(K::Enter)
    );
    assert_eq!(field_key(Field::LayerRename, &p(Key::Up)), None);
    assert_eq!(
        field_key(Field::LayerRename, &p(Key::C).with(CTRL)),
        None,
        "rename has no copy"
    );
    assert_eq!(
        field_key(Field::LayerRename, &p(Key::V).with(CTRL)),
        Some(K::Paste)
    );
    assert_eq!(
        field_key(Field::LayerRename, &txt(Key::Other, P, P)),
        Some(K::Char(TextSource::Ascii))
    );
    assert_eq!(
        field_key(Field::LayerRename, &txt(Key::Other, P, Ctl)),
        None,
        "ascii decides"
    );
    // ui.py:9242 layer search: no Tab/Insert
    assert_eq!(field_key(Field::LayerSearch, &p(Key::Tab)), None);
    assert_eq!(field_key(Field::LayerSearch, &p(Key::Insert)), None);
    assert_eq!(field_key(Field::LayerSearch, &p(Key::Ret)), Some(K::Enter));
    // ui.py:9302 AI chat Enter/modifier/repeat policy
    assert_eq!(field_key(Field::AiChat, &p(Key::Ret)), Some(K::Submit));
    assert_eq!(
        field_key(Field::AiChat, &p(Key::Ret).with(CTRL)),
        Some(K::Submit)
    );
    assert_eq!(
        field_key(Field::AiChat, &p(Key::Ret).with(REPEAT)),
        Some(K::Swallow),
        "held Enter"
    );
    assert_eq!(
        field_key(Field::AiChat, &p(Key::Ret).with(SHIFT | REPEAT)),
        Some(K::Enter)
    );
    for m in [ALT, OSKEY, CTRL | SHIFT] {
        assert_eq!(
            field_key(Field::AiChat, &p(Key::NumpadEnter).with(m)),
            Some(K::Swallow)
        );
    }
    assert_eq!(
        field_key(Field::AiChat, &txt(Key::Other, P, N)),
        Some(K::Char(TextSource::Unicode))
    );
    assert_eq!(
        field_key(Field::AiChat, &txt(Key::Other, N, P)),
        None,
        "AI types unicode"
    );
    assert_eq!(field_key(Field::AiChat, &p(Key::Up)), Some(K::Up));
    // ui.py:9348 bug report: Ctrl+Enter submits, Enter (held too) is a newline
    assert_eq!(
        field_key(Field::BugReport, &p(Key::Ret).with(CTRL)),
        Some(K::Submit)
    );
    assert_eq!(
        field_key(Field::BugReport, &p(Key::Ret).with(REPEAT)),
        Some(K::Enter)
    );
    assert_eq!(
        field_key(Field::BugReport, &txt(Key::Other, N, P)),
        Some(K::Char(TextSource::Ascii))
    );
    // ui.py:9382 print dialog: Tab, Ctrl copy, no Up/Down
    assert_eq!(field_key(Field::PrintDialog, &p(Key::Tab)), Some(K::Tab));
    assert_eq!(
        field_key(Field::PrintDialog, &p(Key::C).with(CTRL)),
        Some(K::Copy)
    );
    assert_eq!(field_key(Field::PrintDialog, &p(Key::Up)), None);
    // every field: releases are never claimed; Alt never types
    for f in [
        Field::LayerRename,
        Field::LayerSearch,
        Field::AiChat,
        Field::BugReport,
        Field::PrintDialog,
    ] {
        assert_eq!(
            field_key(f, &Event::new(Key::BackSpace, Value::Release)),
            None
        );
        assert_eq!(field_key(f, &txt(Key::Other, P, P).with(ALT)), None);
        assert_eq!(
            field_key(f, &p(Key::BackSpace).with(REPEAT)),
            Some(K::Back),
            "held Backspace"
        );
    }
}

fn stages(e: Event, owners: u32, console: u32) -> Vec<Stage> {
    plan(&e, owners, console).stages().to_vec()
}

#[test]
fn plan_orders_owners_like_the_modal() {
    use Stage as S;
    let typed = Event::press(Key::Other).text(Text::Printable, Text::Printable);
    // Popups always get first refusal (ui.py:9198-9216), then the focused field.
    assert_eq!(
        stages(typed, AI_FOCUS | GUMBALL_DRAG, 0),
        [
            S::OfferPopups,
            S::Field(Field::AiChat, FieldKey::Char(TextSource::Unicode))
        ]
    );
    // Layer rename outranks the AI field and the console (ui.py:9222 before 9298).
    assert_eq!(
        stages(typed, LAYER_RENAME | AI_FOCUS, 0),
        [
            S::OfferPopups,
            S::Field(Field::LayerRename, FieldKey::Char(TextSource::Ascii))
        ]
    );
    // Exit confirmation takes Esc before popups (ui.py:9191).
    assert_eq!(
        stages(Event::press(Key::Esc), EXIT_CONFIRM | FLYOUT_OPEN, 0),
        [S::CancelExit]
    );
    // Flyout: Esc closes; a left press is offered then continues (click-through).
    assert_eq!(
        stages(Event::press(Key::Esc), FLYOUT_OPEN, 0),
        [S::OfferPopups, S::Flyout(FlyoutStep::Close)]
    );
    assert_eq!(
        stages(Event::press(Key::LeftMouse), FLYOUT_OPEN, 0),
        [
            S::OfferPopups,
            S::Flyout(FlyoutStep::OfferClick),
            S::OfferPointer,
            S::PassThrough
        ]
    );
    assert_eq!(
        stages(Event::press(Key::RightMouse), FLYOUT_OPEN, 0),
        [
            S::OfferPopups,
            S::OfferLayerRow,
            S::Flyout(FlyoutStep::Close)
        ]
    );
    // Dock right-click claims cover the RELEASE too (ui.py:3062).
    assert_eq!(
        stages(Event::new(Key::RightMouse, Value::Release), 0, 0),
        [S::OfferPopups, S::OfferDockClick, S::PassThrough]
    );
    // Print dialog: mouse move updates AND passes through; keys belong to it.
    assert_eq!(
        stages(
            Event::new(Key::MouseMove, Value::Other),
            PRINT_DIALOG | SEL_DRAG,
            0
        ),
        [S::OfferPopups, S::PrintMove]
    );
    assert_eq!(
        stages(Event::press(Key::Ret), PRINT_DIALOG, CONSOLE_LAST_COMMAND),
        [
            S::OfferPopups,
            S::Field(Field::PrintDialog, FieldKey::Enter)
        ]
    );
    // Plain console: head keys before captures; captures before the tail.
    assert_eq!(
        stages(Event::press(Key::Ret), GUMBALL_DRAG, 0),
        [S::OfferPopups, S::Console(A::Submit)]
    );
    assert_eq!(
        stages(typed, GUMBALL_DRAG, CONSOLE_FOCUSED),
        [S::OfferPopups, S::Console(A::Insert)]
    );
}

#[test]
fn captures_hold_the_pointer_until_their_end_event() {
    use CaptureStep as C;
    use Stage as S;
    let mv = Event::new(Key::MouseMove, Value::Other);
    let lmb_up = Event::new(Key::LeftMouse, Value::Release);
    for (bit, cap) in [
        (GUMBALL_DRAG, Capture::Gumball),
        (CP_DRAG, Capture::ControlPoint),
        (TRIM_DRAG, Capture::Trim),
        (SEL_DRAG, Capture::Selection),
        (GIZMO_DRAG, Capture::Gizmo),
    ] {
        assert_eq!(
            stages(mv, bit, 0),
            [S::OfferPopups, S::Capture(cap, C::Move)]
        );
        assert_eq!(
            stages(lmb_up, bit, 0),
            [S::OfferPopups, S::Capture(cap, C::End)]
        );
    }
    // Gumball: Alt tap/hold and Shift re-decide (ui.py:9533-9566).
    assert_eq!(
        stages(Event::press(Key::LeftAlt), GUMBALL_DRAG, 0)[1],
        S::Capture(Capture::Gumball, C::AltPress)
    );
    assert_eq!(
        stages(Event::new(Key::RightAlt, Value::Release), GUMBALL_DRAG, 0)[1],
        S::Capture(Capture::Gumball, C::AltRelease)
    );
    assert_eq!(
        stages(Event::new(Key::LeftShift, Value::Release), GUMBALL_DRAG, 0)[1],
        S::Capture(Capture::Gumball, C::ShiftChange)
    );
    // Relocate: commits on PRESS, swallows the release, RMB cancels (ui.py:9584-9612).
    assert_eq!(
        stages(Event::press(Key::LeftMouse), RELOCATE, 0)[1],
        S::Capture(Capture::Relocate, C::End)
    );
    assert_eq!(
        stages(lmb_up, RELOCATE | PENDING_MENU, 0)[1],
        S::Capture(Capture::Relocate, C::SwallowRelease)
    );
    assert_eq!(
        stages(Event::press(Key::RightMouse), RELOCATE, 0).last(),
        Some(&S::Capture(Capture::Relocate, C::Cancel))
    );
    // MEASURED: Esc never reaches a capture's own Esc branch -- the console head at
    // ui.py:9473 returns first, so ui.py:9573 (gumball) and the control-point revert
    // after it are unreachable. The plan encodes the real order.
    for bit in [GUMBALL_DRAG, CP_DRAG, SEL_DRAG, RELOCATE] {
        assert_eq!(
            stages(Event::press(Key::Esc), bit, 0),
            [S::OfferPopups, S::Console(A::Escape)]
        );
    }
    // Gizmo drag captures moves and the left release until its end event.
    assert_eq!(
        stages(mv, GIZMO_DRAG, 0),
        [S::OfferPopups, S::Capture(Capture::Gizmo, C::Move)]
    );
    assert_eq!(
        stages(lmb_up, GIZMO_DRAG, 0),
        [S::OfferPopups, S::Capture(Capture::Gizmo, C::End)]
    );
    // Without a capture, a release opens an armed menu (ui.py:9681).
    assert_eq!(
        stages(lmb_up, PENDING_MENU, 0),
        [S::OfferPopups, S::OpenPendingMenu]
    );
    // AI/bug drags own move + release ahead of fields (ui.py:9291, 9335).
    assert_eq!(
        stages(lmb_up, AI_DRAG | BUG_DRAG, 0)[1],
        S::Capture(Capture::AiDrag, C::End)
    );
    assert_eq!(
        stages(mv, BUG_DRAG, 0)[1],
        S::Capture(Capture::BugDrag, C::Move)
    );
}

#[test]
fn every_plan_is_bounded_and_ends_in_a_terminal_stage() {
    let keys = [
        Key::Other,
        Key::Ret,
        Key::NumpadEnter,
        Key::Tab,
        Key::Esc,
        Key::Up,
        Key::BackSpace,
        Key::Del,
        Key::Space,
        Key::F2,
        Key::A,
        Key::Z,
        Key::LeftMouse,
        Key::RightMouse,
        Key::MouseMove,
        Key::WheelUp,
        Key::LeftShift,
        Key::LeftAlt,
        Key::Timer,
    ];
    let mut longest = 0;
    for &key in &keys {
        for value in [Value::Press, Value::Release, Value::Other] {
            for mods in [0, CTRL, SHIFT | REPEAT, ALT] {
                let e = Event::new(key, value)
                    .with(mods)
                    .text(Text::Printable, Text::Printable);
                for owners in 0..(1u32 << 15) {
                    let p = plan(&e, owners, CONSOLE_FOCUSED | CONSOLE_LAST_COMMAND);
                    let s = p.stages();
                    longest = longest.max(s.len());
                    assert!(Plan::is_terminal(s.last().unwrap()), "{e:?} {owners:#x}");
                    assert!(s[..s.len() - 1].iter().all(|x| !Plan::is_terminal(x)));
                    assert_eq!(
                        s[0] == Stage::CancelExit,
                        key == Key::Esc && value == Value::Press && owners & EXIT_CONFIRM != 0
                    );
                }
            }
        }
    }
    assert!(longest <= PLAN_CAPACITY, "longest plan {longest}");
}

#[test]
fn escrow_swallows_every_event_of_a_key_until_its_release() {
    // shell_popup.py:169-176: `guarded = event.type in escrow` for ANY value.
    let mut g = ReleaseGuard::default();
    g.arm(b"LEFTMOUSE").unwrap();
    g.arm(b"LEFTMOUSE").unwrap(); // a set: re-arming is one guard
    assert_eq!(g.len(), 1);
    assert_eq!(g.filter(b"MOUSEMOVE", Value::Other), Guarded::Pass);
    assert_eq!(g.filter(b"RIGHTMOUSE", Value::Release), Guarded::Pass);
    assert_eq!(
        g.filter(b"LEFTMOUSE", Value::Press),
        Guarded::Suppress,
        "held/repeat press"
    );
    assert!(g.is_armed(b"LEFTMOUSE"), "a press does not disarm");
    assert_eq!(g.filter(b"LEFTMOUSE", Value::Release), Guarded::Suppress);
    assert_eq!(
        g.filter(b"LEFTMOUSE", Value::Release),
        Guarded::Pass,
        "only once"
    );
    // Any Blender identifier, not just the routing Key enum.
    g.arm(b"NDOF_BUTTON_FIT").unwrap();
    assert_eq!(
        g.filter(b"NDOF_BUTTON_FIT", Value::Release),
        Guarded::Suppress
    );
    // Focus loss drops every pending guard (shell_popup.py:172).
    g.arm(b"ESC").unwrap();
    g.arm(b"K").unwrap();
    assert_eq!(g.filter(b"WINDOW_DEACTIVATE", Value::Other), Guarded::Pass);
    assert!(g.is_empty());
    assert_eq!(g.filter(b"ESC", Value::Release), Guarded::Pass);
    // Bounds are explicit errors, never silent truncation.
    assert_eq!(g.arm(b""), Err(GuardFull));
    assert_eq!(g.arm(&[b'K'; 65]), Err(GuardFull));
    for i in 0..GUARD_CAPACITY {
        g.arm(format!("K{i}").as_bytes()).unwrap();
    }
    assert_eq!(g.arm(b"ONE_MORE"), Err(GuardFull));
    assert_eq!(g.arm(b"K7"), Ok(()), "an armed name still fits when full");
}

#[test]
fn escrow_adopts_failed_owner_guards_like_shell_popup() {
    let pending: [&[u8]; 2] = [b"HOME", b"RIGHT_ARROW"];
    // Keyboard failure while open: native guards plus the failing press.
    let mut g = ReleaseGuard::default();
    g.adopt(pending, Some((b"RET".as_slice(), Value::Press, true)))
        .unwrap();
    assert!(["HOME", "RIGHT_ARROW", "RET"]
        .iter()
        .all(|k| g.is_armed(k.as_bytes())));
    // A failing RELEASE is not escrowed a second time (shell_popup.py:190).
    let mut g = ReleaseGuard::default();
    g.adopt(pending, Some((b"HOME".as_slice(), Value::Release, true)))
        .unwrap();
    assert!(!g.is_armed(b"HOME") && g.is_armed(b"RIGHT_ARROW"));
    // A closed popup's failing press, and non-releasing events, add nothing (:191).
    for (key, value, open) in [
        (b"LEFTMOUSE".as_slice(), Value::Press, false),
        (b"MOUSEMOVE", Value::Press, true),
        (b"INBETWEEN_MOUSEMOVE", Value::Press, true),
        (b"WHEELUPMOUSE", Value::Press, true),
        (b"TIMER1", Value::Press, true),
        (b"TRACKPADPAN", Value::Press, true),
        (b"WINDOW_DEACTIVATE", Value::Press, true),
        (b"A", Value::Other, true),
    ] {
        let mut g = ReleaseGuard::default();
        g.adopt([], Some((key, value, open))).unwrap();
        assert!(g.is_empty(), "{}", String::from_utf8_lossy(key));
    }
    let mut g = ReleaseGuard::default();
    g.adopt(
        [],
        Some((b"LEFTMOUSE".as_slice(), Value::DoubleClick, true)),
    )
    .unwrap();
    assert!(g.is_armed(b"LEFTMOUSE"));
    // Draw failures adopt without an event (shell_popup.py:205-213).
    let mut g = ReleaseGuard::default();
    g.adopt(pending, None).unwrap();
    assert_eq!(g.len(), 2);
}

fn guard_op(handle: u64, op: u32, key: &str, value: &str, names: &[u8], flags: u32) -> (u32, u64) {
    let mut out = u64::MAX;
    let rc = unsafe {
        crate::modal_ffi::narwhal_ui_modal_guard(
            handle,
            op,
            key.as_ptr(),
            key.len(),
            value.as_ptr(),
            value.len(),
            names.as_ptr(),
            names.len(),
            flags,
            &mut out,
        )
    };
    (rc, out)
}

#[test]
fn guard_abi_lifecycle_and_rejection() {
    use crate::modal_ffi::narwhal_ui_modal_abi;
    assert_eq!(narwhal_ui_modal_abi(), 1);
    let (rc, h) = guard_op(0, 0, "", "", b"", 0);
    assert_eq!(rc, 0);
    let (_, h2) = guard_op(0, 0, "", "", b"", 0);
    assert!(h != 0 && h2 > h, "monotonic nonzero handles");
    assert_eq!(
        guard_op(h, 3, "RET", "PRESS", b"HOME\0LEFTMOUSE", 1),
        (0, 3)
    );
    assert_eq!(guard_op(h, 5, "", "", b"", 0), (0, 3));
    assert_eq!(
        guard_op(h2, 5, "", "", b"", 0),
        (0, 0),
        "owners are independent"
    );
    assert_eq!(guard_op(h, 2, "HOME", "PRESS", b"", 0), (0, 1));
    assert_eq!(guard_op(h, 2, "HOME", "RELEASE", b"", 0), (0, 1));
    assert_eq!(guard_op(h, 2, "HOME", "RELEASE", b"", 0), (0, 0));
    // all-or-nothing adopt on a bad name
    assert_eq!(guard_op(h, 3, "", "", b"A\0\0B", 0).0, 3);
    assert_eq!(guard_op(h, 5, "", "", b"", 0), (0, 2));
    assert_eq!(guard_op(h, 4, "", "", b"", 0), (0, 0));
    assert_eq!(guard_op(h, 5, "", "", b"", 0), (0, 0));
    // argument errors
    for (handle, op, key, names, flags) in [
        (h, 6, "", b"".as_slice(), 0),
        (h, 2, "", b"", 0),
        (h, 5, "K", b"", 0),
        (h, 2, "K", b"X", 0),
        (h, 3, "", b"", 2),
        (7, 0, "", b"", 0),
    ] {
        assert_eq!(guard_op(handle, op, key, "", names, flags).0, 1, "op {op}");
    }
    assert_eq!(guard_op(h, 1, "", "", b"", 0).0, 0);
    assert_eq!(guard_op(h, 1, "", "", b"", 0).0, 2, "destroyed");
    assert_eq!(guard_op(h, 2, "K", "PRESS", b"", 0).0, 2, "stale handle");
    assert_eq!(guard_op(h2, 1, "", "", b"", 0).0, 0);
}

fn ffi_plan(
    key: &str,
    value: &str,
    text: &str,
    flags: u32,
    owners: u32,
    console: u32,
) -> Vec<(u32, u32)> {
    let t: Vec<u32> = text.chars().map(u32::from).collect();
    let mut out = [crate::modal_ffi::ModalStage::default(); PLAN_CAPACITY];
    let mut n = usize::MAX;
    let rc = unsafe {
        crate::modal_ffi::narwhal_ui_modal_plan(
            key.as_ptr(),
            key.len(),
            value.as_ptr(),
            value.len(),
            t.as_ptr(),
            t.len(),
            t.as_ptr(),
            t.len(),
            flags,
            owners,
            console,
            out.as_mut_ptr(),
            out.len(),
            &mut n,
        )
    };
    assert_eq!(rc, 0);
    out[..n].iter().map(|s| (s.kind, s.detail)).collect()
}

#[test]
fn plan_abi_encodes_stages() {
    // AI chat typing: popups, then Field(AiChat=2, CharUnicode=17).
    assert_eq!(
        ffi_plan("K", "PRESS", "k", 0, AI_FOCUS, 0),
        [(2, 0), (3, 2 << 8 | 17)]
    );
    // Bug report Ctrl+Enter: Field(BugReport=3, Submit=1).
    assert_eq!(
        ffi_plan("RET", "PRESS", "", CTRL, BUG_FOCUS, 0),
        [(2, 0), (3, 3 << 8 | 1)]
    );
    // Relocate's release: Capture(Relocate=3, SwallowRelease=6).
    assert_eq!(
        ffi_plan("LEFTMOUSE", "RELEASE", "", 0, RELOCATE, 0),
        [(2, 0), (7, 3 << 8 | 6)]
    );
    assert_eq!(
        ffi_plan("LEFTMOUSE", "RELEASE", "", 0, GIZMO_DRAG, 0),
        [(2, 0), (7, 7 << 8 | 1)]
    );
    // Exit confirmation and console head/tail codes.
    assert_eq!(ffi_plan("ESC", "PRESS", "", 0, EXIT_CONFIRM, 0), [(1, 0)]);
    assert_eq!(
        ffi_plan("RET", "PRESS", "", 0, 0, 0),
        [(2, 0), (11, A::Submit as u32)]
    );
    assert_eq!(
        ffi_plan("K", "PRESS", "k", 0, 0, CONSOLE_FOCUSED),
        [(2, 0), (11, A::Insert as u32)]
    );
    assert_eq!(
        ffi_plan("LEFTMOUSE", "PRESS", "", 0, FLYOUT_OPEN, 0),
        [(2, 0), (5, 1), (13, 0), (0, 0)]
    );
    // Arguments: unknown owner bit, small capacity, null count.
    let mut out = [crate::modal_ffi::ModalStage::default(); PLAN_CAPACITY];
    let mut n = 0usize;
    let call = |owners: u32,
                cap: usize,
                count: *mut usize,
                out: *mut crate::modal_ffi::ModalStage| unsafe {
        crate::modal_ffi::narwhal_ui_modal_plan(
            b"A".as_ptr(),
            1,
            b"PRESS".as_ptr(),
            5,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            owners,
            0,
            out,
            cap,
            count,
        )
    };
    assert_eq!(call(1 << 16, PLAN_CAPACITY, &mut n, out.as_mut_ptr()), 1);
    assert_eq!(call(0, PLAN_CAPACITY - 1, &mut n, out.as_mut_ptr()), 1);
    assert_eq!(
        call(0, PLAN_CAPACITY, std::ptr::null_mut(), out.as_mut_ptr()),
        1
    );
    assert_eq!(call(0, PLAN_CAPACITY, &mut n, out.as_mut_ptr()), 0);
}

/// KNOWN FINDING (#211, not fixed by design): the console head's Esc (ui.py:9473)
/// returns before every drag branch, so the Gumball Esc (ui.py:9573), the
/// control-point Esc revert and the selection-drag Esc branch are unreachable. Esc
/// during a control-point drag cancels the command and does NOT revert the drag.
/// A deliberate fix must flip this expectation (and the ModalTrace twin).
#[test]
fn known_finding_esc_never_reaches_a_drag() {
    for bit in [GUMBALL_DRAG, CP_DRAG, SEL_DRAG, TRIM_DRAG] {
        assert_eq!(
            stages(Event::press(Key::Esc), bit, 0),
            [Stage::OfferPopups, Stage::Console(A::Escape)],
            "owners {bit:#x}"
        );
    }
}

#[test]
fn routing_overhead() {
    // MEASURED cost of the integrated FFI route and of a full plan, per event.
    let n = 200_000u32;
    let events = [
        ("A", "PRESS", "a"),
        ("MOUSEMOVE", "NOTHING", ""),
        ("RET", "PRESS", ""),
        ("LEFT_ARROW", "PRESS", ""),
    ];
    let start = Instant::now();
    let mut sink = 0u32;
    for i in 0..n {
        let (k, v, u) = events[(i % 4) as usize];
        sink = sink.wrapping_add(route(k, v, u, u, 0, (i & 31) | TAIL).action);
    }
    let ffi_ns = start.elapsed().as_nanos() as f64 / f64::from(n);
    let start = Instant::now();
    let e = Event::press(Key::Other).text(Text::Printable, Text::Printable);
    for i in 0..n {
        sink = sink.wrapping_add(plan(&e, i & 0x7fff, CONSOLE_FOCUSED).stages().len() as u32);
    }
    let plan_ns = start.elapsed().as_nanos() as f64 / f64::from(n);
    println!("ROUTING_OVERHEAD ffi_console_ns={ffi_ns:.1} plan_ns={plan_ns:.1} sink={sink}");
    // Generous bound so debug builds pass; release measures far below it.
    assert!(ffi_ns < 20_000.0 && plan_ns < 20_000.0);
}

#[test]
fn native_input_bridge_matches_modal_plan_and_console_route() {
    // host_core::input constants: SHIFT=1, CTRL=2, ALT=4, META=8.
    const NH_KEY: u32 = 1;
    const NH_PRESS: u32 = 1;
    const NH_RELEASE: u32 = 2;
    const NH_REPEAT: u32 = 3;
    const NH_SHIFT: u32 = 1;
    const NH_CTRL: u32 = 2;

    // Enter / NumpadEnter submit; Esc / Tab route to head console actions.
    let enter = Event::from_native_input(NH_KEY, NH_PRESS, 0x101, NH_SHIFT, b"", false).unwrap();
    assert!(enter.shift() && !enter.ctrl());
    assert_eq!(
        stages(enter, GUMBALL_DRAG, 0),
        [Stage::OfferPopups, Stage::Console(A::Submit)]
    );
    let pad_enter = Event::from_native_input(NH_KEY, NH_PRESS, 0x14F, 0, b"", false).unwrap();
    assert_eq!(
        console_route(&pad_enter, CONSOLE_FOCUSED).action,
        A::PassThrough
    );
    assert_eq!(
        stages(pad_enter, LAYER_RENAME, 0),
        [
            Stage::OfferPopups,
            Stage::Field(Field::LayerRename, FieldKey::Enter)
        ]
    );
    let esc = Event::from_native_input(NH_KEY, NH_PRESS, 0x100, 0, b"", false).unwrap();
    assert_eq!(
        stages(esc, EXIT_CONFIRM | FLYOUT_OPEN, 0),
        [Stage::CancelExit]
    );
    let tab = Event::from_native_input(NH_KEY, NH_PRESS, 0x102, 0, b"", false).unwrap();
    assert_eq!(console_route(&tab, 0).action, A::Tab);

    // Modifier transposition: host_core CTRL=2 -> routing CTRL=1, SHIFT=1 -> routing SHIFT=2.
    let ctrl_a =
        Event::from_native_input(NH_KEY, NH_PRESS, b'A' as u32, NH_CTRL, b"", false).unwrap();
    assert!(ctrl_a.ctrl() && !ctrl_a.shift());
    assert_eq!(
        console_route(&ctrl_a, CONSOLE_FOCUSED | TAIL).action,
        A::SelectAll
    );
    let shift_left =
        Event::from_native_input(NH_KEY, NH_PRESS, 0x10A, NH_SHIFT, b"", false).unwrap();
    assert_eq!(
        console_route(&shift_left, CONSOLE_FOCUSED | TAIL),
        ConsoleRoute {
            action: A::Left,
            select: true,
            text: TextSource::None,
            shift: false,
        }
    );

    // Multi-byte UTF-8 scalar ('é' / '€') routes as Unicode-only printable text (ascii=Absent).
    let euro =
        Event::from_native_input(NH_KEY, NH_PRESS, 0, 0, "\u{20ac}".as_bytes(), false).unwrap();
    assert_eq!(euro.unicode, Text::Printable);
    assert_eq!(euro.ascii, Text::Absent);
    assert_eq!(
        console_route(&euro, CONSOLE_FOCUSED | TAIL),
        ConsoleRoute {
            action: A::Insert,
            select: false,
            text: TextSource::Unicode,
            shift: false,
        }
    );

    // Repeat sets REPEAT flag while keeping Value::Press (matching Blender's event model).
    let rep_back = Event::from_native_input(NH_KEY, NH_REPEAT, 0x103, 0, b"", false).unwrap();
    assert!(rep_back.repeat());
    assert_eq!(
        console_route(&rep_back, CONSOLE_FOCUSED | TAIL).action,
        A::Backspace
    );

    // Invalid shapes are rejected cleanly without panic.
    assert!(Event::from_native_input(NH_KEY, NH_RELEASE, b'A' as u32, 0, b"a", false).is_none());
    assert!(Event::from_native_input(NH_KEY, NH_PRESS, b'A' as u32, 0, b"ab", false).is_none());
    assert!(Event::from_native_input(NH_KEY, NH_PRESS, b'A' as u32, 0, &[0xC3], false).is_none());
    assert!(Event::from_native_input(NH_KEY, NH_PRESS, b'A' as u32, 0x20, b"", false).is_none());
    assert!(Event::from_native_input(99, NH_PRESS, 0, 0, b"", false).is_none());
}

// --------------------------------------------------------------------------------
// Pointer plan tests (#365): overlaps, full priority cascade, FFI safety, parity
// --------------------------------------------------------------------------------

fn ptr_stages(phase: PointerPhase, e: Event, hits: u64) -> Vec<PointerStage> {
    pointer_plan(phase, &e, hits).stages().to_vec()
}

fn ptr_ffi(
    phase: u32,
    key: &str,
    value: &str,
    flags: u32,
    hits: u64,
) -> (u32, Vec<crate::modal_ffi::ModalStage>) {
    use crate::modal_ffi::{narwhal_ui_pointer_plan, ModalStage};
    let mut out = [std::mem::MaybeUninit::<ModalStage>::uninit(); POINTER_PLAN_CAPACITY];
    let mut count = std::mem::MaybeUninit::<usize>::uninit();
    let rc = unsafe {
        narwhal_ui_pointer_plan(
            phase,
            key.as_ptr(),
            key.len(),
            value.as_ptr(),
            value.len(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            flags,
            hits,
            out.as_mut_ptr() as *mut ModalStage,
            POINTER_PLAN_CAPACITY,
            count.as_mut_ptr(),
        )
    };
    if rc != 0 {
        return (rc, Vec::new());
    }
    let n = unsafe { count.assume_init() };
    assert!((1..=POINTER_PLAN_CAPACITY).contains(&n));
    let stages = (0..n).map(|i| unsafe { out[i].assume_init() }).collect();
    (rc, stages)
}

#[test]
fn pointer_plan_required_overlaps() {
    use PointerPhase as Ph;
    use PointerStage as S;
    let lmb_press = Event::press(Key::LeftMouse);
    let lmb_release = Event::new(Key::LeftMouse, Value::Release);
    let in_vp = PTR_IN_VIEW3D | PTR_HAS_REGION | PTR_HAS_SPACE;

    // 1. Title over a Gumball handle: PaneTitle wins; Gumball and selection are never offered.
    let title_over_gumball = ptr_stages(Ph::ModalPointer, lmb_press, in_vp | PTR_PANE_TITLE);
    assert_eq!(title_over_gumball.last(), Some(&S::PaneTitle));
    assert!(!title_over_gumball.contains(&S::OfferGumballRelocate));
    assert!(!title_over_gumball.contains(&S::OfferGumballBegin));
    assert!(!title_over_gumball.contains(&S::SelectionIdle));

    // Without title hit, Gumball and selection ARE offered.
    let gumball_reachable = ptr_stages(Ph::ModalPointer, lmb_press, in_vp);
    assert!(gumball_reachable.contains(&S::OfferGumballRelocate));
    assert!(gumball_reachable.contains(&S::OfferGumballBegin));
    assert_eq!(gumball_reachable.last(), Some(&S::SelectionIdle));

    // 2. Autocomplete list (item and padding box) over the tab strip: autocomplete wins.
    let ac_item = ptr_stages(
        Ph::ModalPointer,
        lmb_press,
        in_vp | PTR_COMPLETION_ITEM | PTR_VIEWPORT_TAB,
    );
    assert_eq!(ac_item.last(), Some(&S::CompletionItem));
    assert!(!ac_item.contains(&S::ViewportTab));

    let ac_box = ptr_stages(
        Ph::ModalPointer,
        lmb_press,
        in_vp | PTR_COMPLETION_BOX | PTR_VIEWPORT_TAB,
    );
    assert_eq!(ac_box.last(), Some(&S::CompletionBox));
    assert!(!ac_box.contains(&S::ViewportTab));

    // 3. Osnap panel click outside any viewport: claimed BEFORE VIEW_3D guard.
    let osnap_out = ptr_stages(Ph::ModalPointer, lmb_press, PTR_OSNAP_PANEL);
    assert_eq!(osnap_out, vec![S::OfferCommandBar, S::OsnapPanel]);

    // 4. Status-bar click outside any viewport: passes through.
    let status_out = ptr_stages(Ph::ModalPointer, lmb_press, 0);
    assert_eq!(
        status_out,
        vec![
            S::OfferCommandBar,
            S::OfferAiPanel,
            S::OfferBugPanel,
            S::PassThrough
        ]
    );

    // 5. Pending menu opens on left release without reaching any other owner.
    let pending = ptr_stages(
        Ph::ModalPointer,
        lmb_release,
        PTR_PENDING_MENU | PTR_OSNAP_PANEL | in_vp,
    );
    assert_eq!(pending, vec![S::OpenPendingMenu]);
}

#[test]
fn pointer_plan_view_cube_claims_before_selection_and_point_pick() {
    use PointerPhase as Ph;
    use PointerStage as S;
    let lmb = Event::press(Key::LeftMouse);
    let in_vp = PTR_IN_VIEW3D | PTR_HAS_REGION | PTR_HAS_SPACE;

    // Inside a viewport with an active command waiting for a point: the cube is
    // chrome and claims first, so the click never places a point or grabs the Gumball.
    let cube = ptr_stages(
        Ph::ModalPointer,
        lmb,
        in_vp | PTR_VIEW_CUBE | PTR_ACTIVE_COMMAND | PTR_WANTS_POINT | PTR_AT_SELECTION_STEP,
    );
    assert_eq!(cube.last(), Some(&S::ViewCube));
    assert!(!cube.contains(&S::OfferPointPick));
    assert!(!cube.contains(&S::OfferGumballBegin));

    // The floating autocomplete list still wins over the cube.
    let ac_over_cube = ptr_stages(
        Ph::ModalPointer,
        lmb,
        in_vp | PTR_VIEW_CUBE | PTR_COMPLETION_ITEM,
    );
    assert_eq!(ac_over_cube.last(), Some(&S::CompletionItem));
    assert!(!ac_over_cube.contains(&S::ViewCube));

    // Idle shell chrome (the console modal) claims it before other pane chrome.
    let chrome = ptr_stages(Ph::ShellChrome, lmb, PTR_VIEW_CUBE | PTR_VIEWPORT_TAB);
    assert_eq!(chrome.last(), Some(&S::ViewCube));
    assert!(!chrome.contains(&S::ChromeViewportTab));

    // The C ABI encodes the same stage code (49) for the shell-chrome phase.
    let (rc, stages) = ptr_ffi(1, "LEFTMOUSE", "PRESS", 0, PTR_VIEW_CUBE);
    assert_eq!(rc, 0);
    assert_eq!(stages.last().map(|s| s.kind), Some(49));
}

#[test]
fn pointer_plan_view_gizmo_claims_before_selection_and_point_pick() {
    use PointerPhase as Ph;
    use PointerStage as S;
    let lmb = Event::press(Key::LeftMouse);
    let in_vp = PTR_IN_VIEW3D | PTR_HAS_REGION | PTR_HAS_SPACE;

    // Inside a viewport with an active command waiting for a point: the gizmo
    // is chrome and claims first, so the click never places a point or grabs the Gumball.
    let gizmo = ptr_stages(
        Ph::ModalPointer,
        lmb,
        in_vp | PTR_VIEW_GIZMO | PTR_ACTIVE_COMMAND | PTR_WANTS_POINT | PTR_AT_SELECTION_STEP,
    );
    assert_eq!(gizmo.last(), Some(&S::ViewGizmo));
    assert!(!gizmo.contains(&S::OfferPointPick));
    assert!(!gizmo.contains(&S::OfferGumballBegin));

    // The floating autocomplete list still wins over the gizmo.
    let ac_over_gizmo = ptr_stages(
        Ph::ModalPointer,
        lmb,
        in_vp | PTR_VIEW_GIZMO | PTR_COMPLETION_ITEM,
    );
    assert_eq!(ac_over_gizmo.last(), Some(&S::CompletionItem));
    assert!(!ac_over_gizmo.contains(&S::ViewGizmo));

    // Idle shell chrome (the console modal) claims it before other pane chrome.
    let chrome = ptr_stages(Ph::ShellChrome, lmb, PTR_VIEW_GIZMO | PTR_VIEWPORT_TAB);
    assert_eq!(chrome.last(), Some(&S::ViewGizmo));
    assert!(!chrome.contains(&S::ChromeViewportTab));

    // The C ABI encodes a distinct stage code (50) for the shell-chrome phase,
    // leaving the view cube's stage code (49) unchanged.
    let (rc, stages) = ptr_ffi(1, "LEFTMOUSE", "PRESS", 0, PTR_VIEW_GIZMO);
    assert_eq!(rc, 0);
    assert_eq!(stages.last().map(|s| s.kind), Some(50));

    // If a caller reports both hit bits, the unchanged view-cube stage still
    // claims first and ends the plan, so the cube's routing behaviour is intact.
    let both = ptr_stages(Ph::ShellChrome, lmb, PTR_VIEW_CUBE | PTR_VIEW_GIZMO);
    assert_eq!(both.last(), Some(&S::ViewCube));
}

#[test]
fn pointer_plan_full_left_press_priority_cascade() {
    use PointerPhase as Ph;
    use PointerStage as S;
    let lmb = Event::press(Key::LeftMouse);
    let in_vp = PTR_IN_VIEW3D | PTR_HAS_REGION | PTR_HAS_SPACE;

    // Dock / outside-viewport priority order: Osnap > LeftHeader > SidebarAction > RightTab
    // > (OfferAiPanel, OfferBugPanel) > DisplayPanel > PropertiesDetails > LayerSearch
    // > LayerMenuButton > LayerNewButton > LayerRow.
    let ordered_dock: &[(u64, S)] = &[
        (PTR_OSNAP_PANEL, S::OsnapPanel),
        (PTR_LEFT_HEADER, S::LeftHeader),
        (PTR_SIDEBAR_ACTION, S::SidebarAction),
        (PTR_RIGHT_TAB, S::RightTab),
        (PTR_DISPLAY_PANEL, S::DisplayPanel),
        (PTR_PROPERTIES_DETAILS, S::PropertiesDetails),
        (PTR_LAYER_SEARCH, S::LayerSearch),
        (PTR_LAYER_MENU_BUTTON, S::LayerMenuButton),
        (PTR_LAYER_NEW_BUTTON, S::LayerNewButton),
        (PTR_LAYER_ROW, S::LayerRow),
    ];
    for (i, &(_, expected)) in ordered_dock.iter().enumerate() {
        let mask: u64 = ordered_dock[i..]
            .iter()
            .map(|(b, _)| *b)
            .fold(0, |a, b| a | b);
        let plan = ptr_stages(Ph::ModalPointer, lmb, mask | in_vp);
        assert_eq!(plan.last(), Some(&expected), "dock priority index {i}");
    }

    // Inside-viewport chrome priority order: CompletionItem > CompletionBox > ViewportTab
    // > PaneTitle > PaneCornerButton > PaneTitleArrow.
    let ordered_vp: &[(u64, S)] = &[
        (PTR_COMPLETION_ITEM, S::CompletionItem),
        (PTR_COMPLETION_BOX, S::CompletionBox),
        (PTR_VIEWPORT_TAB, S::ViewportTab),
        (PTR_PANE_TITLE, S::PaneTitle),
        (PTR_PANE_CORNER_BUTTON, S::PaneCornerButton),
        (PTR_PANE_TITLE_ARROW, S::PaneTitleArrow),
    ];
    for (i, &(_, expected)) in ordered_vp.iter().enumerate() {
        let mask: u64 = ordered_vp[i..]
            .iter()
            .map(|(b, _)| *b)
            .fold(0, |a, b| a | b);
        let plan = ptr_stages(Ph::ModalPointer, lmb, in_vp | mask);
        assert_eq!(plan.last(), Some(&expected), "viewport priority index {i}");
    }

    // Side effects: unfocus layer search on outside click; commit layer rename when not on row.
    let side_fx = ptr_stages(
        Ph::ModalPointer,
        lmb,
        PTR_LAYER_SEARCH_FOCUSED | PTR_LAYER_RENAME_EDITING,
    );
    assert_eq!(
        side_fx,
        vec![
            S::UnfocusLayerSearch,
            S::OfferCommandBar,
            S::OfferAiPanel,
            S::OfferBugPanel,
            S::CommitLayerRename,
            S::PassThrough,
        ]
    );
    // Clicking ON layer search does NOT unfocus it.
    let on_search = ptr_stages(
        Ph::ModalPointer,
        lmb,
        PTR_LAYER_SEARCH_FOCUSED | PTR_LAYER_SEARCH,
    );
    assert!(!on_search.contains(&S::UnfocusLayerSearch));
    assert_eq!(on_search.last(), Some(&S::LayerSearch));

    // Active command with wants_point offers PointPick before completion/tab strip.
    let cmd_pick = ptr_stages(
        Ph::ModalPointer,
        lmb,
        in_vp | PTR_ACTIVE_COMMAND | PTR_WANTS_POINT | PTR_PANE_TITLE,
    );
    assert!(cmd_pick.contains(&S::OfferPointPick));
    // Active command suppresses idle-only PaneTitle and SelectionIdle.
    assert!(!cmd_pick.contains(&S::PaneTitle));
    assert!(!cmd_pick.contains(&S::SelectionIdle));

    // Active command at selection step routes to SelectionCommand.
    let cmd_sel = ptr_stages(
        Ph::ModalPointer,
        lmb,
        in_vp | PTR_ACTIVE_COMMAND | PTR_AT_SELECTION_STEP,
    );
    assert_eq!(cmd_sel.last(), Some(&S::SelectionCommand));
}

#[test]
fn pointer_plan_shell_chrome_tool_scroll_and_title_doubleclick() {
    use PointerPhase as Ph;
    use PointerStage as S;

    // Tab-strip wheel in ModalPointer.
    assert_eq!(
        ptr_stages(
            Ph::ModalPointer,
            Event::press(Key::WheelDown),
            PTR_VIEWPORT_TAB
        ),
        vec![S::TabStripWheel { down: true }]
    );
    assert_eq!(
        ptr_stages(
            Ph::ModalPointer,
            Event::press(Key::WheelUp),
            PTR_VIEWPORT_TAB
        ),
        vec![S::TabStripWheel { down: false }]
    );
    assert_eq!(
        ptr_stages(Ph::ModalPointer, Event::press(Key::WheelUp), 0),
        vec![S::ViewWheelPassThrough]
    );

    // ShellChrome wheel priority: CmdbarTabRow > ToolScrollViewport > LayerScrollViewport.
    let wheel_shift = Event::press(Key::WheelDown).with(SHIFT);
    assert_eq!(
        ptr_stages(
            Ph::ShellChrome,
            wheel_shift,
            PTR_CMDBAR_TAB_ROW | PTR_TOOL_SCROLL_VIEWPORT | PTR_LAYER_SCROLL_VIEWPORT
        ),
        vec![S::ScrollCategoryStrip {
            down: true,
            horizontal: true
        }]
    );
    assert_eq!(
        ptr_stages(
            Ph::ShellChrome,
            wheel_shift,
            PTR_TOOL_SCROLL_VIEWPORT | PTR_LAYER_SCROLL_VIEWPORT
        ),
        vec![S::ScrollToolBand {
            down: true,
            horizontal: true
        }]
    );
    assert_eq!(
        ptr_stages(
            Ph::ShellChrome,
            Event::press(Key::WheelUp),
            PTR_LAYER_SCROLL_VIEWPORT
        ),
        vec![S::ScrollLayerList {
            down: false,
            horizontal: false
        }]
    );

    // ShellChrome right click: flyout > sidebar.
    assert_eq!(
        ptr_stages(
            Ph::ShellChrome,
            Event::press(Key::RightMouse),
            PTR_SIDEBAR_FLYOUT_ACTION | PTR_SIDEBAR_ACTION
        ),
        vec![S::ClearSidebarTooltip, S::ChromeRightFlyout]
    );

    // ShellChrome left click: ViewportTab > PaneCorner > PaneTitleArrow > PaneTitle.
    assert_eq!(
        ptr_stages(
            Ph::ShellChrome,
            Event::press(Key::LeftMouse),
            PTR_CMDBAR_BODY | PTR_VIEWPORT_TAB | PTR_PANE_TITLE
        ),
        vec![
            S::ClearSidebarTooltip,
            S::UpdateConsoleFocus { focused: true },
            S::ChromeViewportTab
        ]
    );
    assert_eq!(
        ptr_stages(
            Ph::ShellChrome,
            Event::press(Key::LeftMouse),
            PTR_PANE_TITLE_ARROW | PTR_PANE_TITLE
        ),
        vec![
            S::ClearSidebarTooltip,
            S::UpdateConsoleFocus { focused: false },
            S::ChromePaneTitleArrow
        ]
    );

    // ToolScroll: drag move, drag end on LMB release or Esc, thumb vs track page.
    assert_eq!(
        ptr_stages(
            Ph::ToolScroll,
            Event::new(Key::MouseMove, Value::Other),
            PTR_TOOL_SCROLL_DRAG | PTR_TOOL_SCROLL_INDICATOR
        ),
        vec![S::ToolScrollDragMove]
    );
    assert_eq!(
        ptr_stages(
            Ph::ToolScroll,
            Event::new(Key::LeftMouse, Value::Release),
            PTR_TOOL_SCROLL_DRAG
        ),
        vec![S::ToolScrollDragEnd]
    );
    assert_eq!(
        ptr_stages(Ph::ToolScroll, Event::press(Key::Esc), PTR_TOOL_SCROLL_DRAG),
        vec![S::ToolScrollDragEnd]
    );
    assert_eq!(
        ptr_stages(
            Ph::ToolScroll,
            Event::press(Key::LeftMouse),
            PTR_TOOL_SCROLL_INDICATOR | PTR_TOOL_SCROLL_TRACK | PTR_TOOL_SCROLL_THUMB
        ),
        vec![S::ToolScrollThumbPress]
    );
    assert_eq!(
        ptr_stages(
            Ph::ToolScroll,
            Event::press(Key::LeftMouse),
            PTR_TOOL_SCROLL_INDICATOR | PTR_TOOL_SCROLL_TRACK
        ),
        vec![S::ToolScrollTrackPage]
    );

    // TitleDoubleClick: release guard, matching double-click, arrow suppresses double-click.
    assert_eq!(
        ptr_stages(
            Ph::TitleDoubleClick,
            Event::new(Key::LeftMouse, Value::Release),
            PTR_TITLE_RELEASE_GUARD
        ),
        vec![S::TitleReleaseGuard]
    );
    assert_eq!(
        ptr_stages(
            Ph::TitleDoubleClick,
            Event::press(Key::LeftMouse),
            PTR_PANE_TITLE | PTR_TITLE_DOUBLE_CLICK_MATCH
        ),
        vec![S::TitleDoubleClick]
    );
    assert_eq!(
        ptr_stages(
            Ph::TitleDoubleClick,
            Event::press(Key::LeftMouse),
            PTR_PANE_TITLE | PTR_PANE_TITLE_ARROW | PTR_TITLE_DOUBLE_CLICK_MATCH
        ),
        vec![S::ClearLastTitleClick, S::PassThrough]
    );
}

#[test]
fn pointer_plan_ffi_safety_and_error_rejection() {
    use crate::modal_ffi::{
        narwhal_ui_pointer_abi, narwhal_ui_pointer_plan, pointer_stage_code, ModalStage,
    };
    assert_eq!(narwhal_ui_pointer_abi(), 1);

    // Round-trip through FFI matches Rust directly.
    let (rc, got) = ptr_ffi(
        PointerPhase::ModalPointer as u32,
        "LEFTMOUSE",
        "PRESS",
        0,
        PTR_OSNAP_PANEL,
    );
    assert_eq!(rc, 0);
    assert_eq!(
        got,
        vec![
            pointer_stage_code(PointerStage::OfferCommandBar),
            pointer_stage_code(PointerStage::OsnapPanel),
        ]
    );

    // Invalid phase and unknown hit bits fail closed without writing.
    assert_eq!(ptr_ffi(99, "LEFTMOUSE", "PRESS", 0, 0).0, 1);
    assert_eq!(ptr_ffi(2, "LEFTMOUSE", "PRESS", 0, 1u64 << 63).0, 1);
    assert_eq!(ptr_ffi(2, "", "PRESS", 0, 0).0, 1);

    // Capacity < POINTER_PLAN_CAPACITY returns 3 and writes nothing.
    let sentinel = ModalStage {
        kind: 0xDEAD,
        detail: 0xBEEF,
    };
    let mut out = [sentinel; POINTER_PLAN_CAPACITY];
    let mut count = 999usize;
    let rc = unsafe {
        narwhal_ui_pointer_plan(
            2,
            b"LEFTMOUSE".as_ptr(),
            9,
            b"PRESS".as_ptr(),
            5,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            PTR_OSNAP_PANEL,
            out.as_mut_ptr(),
            POINTER_PLAN_CAPACITY - 1,
            &mut count,
        )
    };
    assert_eq!(rc, 3);
    assert_eq!(count, 999);
    assert_eq!(out[0], sentinel);

    // Overlapping output & count buffer fails closed (status 1) with no write.
    let mut raw = [0xAAu8; 256];
    let base = raw.as_mut_ptr();
    let aligned = ((base as usize + 7) & !7) as *mut ModalStage;
    let overlapping_count = aligned as *mut usize;
    let rc = unsafe {
        narwhal_ui_pointer_plan(
            2,
            b"LEFTMOUSE".as_ptr(),
            9,
            b"PRESS".as_ptr(),
            5,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            0,
            aligned,
            POINTER_PLAN_CAPACITY,
            overlapping_count,
        )
    };
    assert_eq!(rc, 1);
    assert!(
        raw.iter().all(|&b| b == 0xAA),
        "no partial write on overlap"
    );

    // Overlapping input key & output buffer fails closed (status 1).
    let rc = unsafe {
        narwhal_ui_pointer_plan(
            2,
            aligned as *const u8,
            9,
            b"PRESS".as_ptr(),
            5,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            0,
            aligned,
            POINTER_PLAN_CAPACITY,
            &mut count,
        )
    };
    assert_eq!(rc, 1);
    assert_eq!(count, 999);
}

#[test]
fn pointer_plan_bounded_and_always_ends_terminal() {
    let phases = [
        PointerPhase::TitleDoubleClick,
        PointerPhase::ShellChrome,
        PointerPhase::ModalPointer,
        PointerPhase::ToolScroll,
    ];
    let keys = [
        Key::LeftMouse,
        Key::RightMouse,
        Key::MouseMove,
        Key::WheelUp,
        Key::WheelDown,
        Key::Esc,
        Key::A,
    ];
    let values = [
        Value::Press,
        Value::Release,
        Value::DoubleClick,
        Value::Other,
    ];
    let masks = [
        0u64,
        POINTER_HIT_MASK,
        PTR_IN_VIEW3D
            | PTR_HAS_REGION
            | PTR_HAS_SPACE
            | PTR_LAYER_SEARCH_FOCUSED
            | PTR_LAYER_RENAME_EDITING,
        PTR_IN_VIEW3D
            | PTR_HAS_REGION
            | PTR_HAS_SPACE
            | PTR_ACTIVE_COMMAND
            | PTR_WANTS_POINT
            | PTR_AT_SELECTION_STEP,
    ];
    for phase in phases {
        for key in keys {
            for value in values {
                for hits in masks {
                    let p = pointer_plan(phase, &Event::new(key, value), hits);
                    assert!(!p.stages().is_empty());
                    assert!(p.stages().len() <= POINTER_PLAN_CAPACITY);
                    assert!(
                        PointerPlan::is_terminal(&p.stages()[p.stages().len() - 1]),
                        "phase={phase:?} key={key:?} value={value:?} hits={hits:#x}"
                    );
                }
            }
        }
    }
}

#[test]
fn pointer_plan_frozen_pre_retirement_python_parity() {
    // Verify the frozen pre-retirement Python fixture exists and matches our Rust pointer_plan.
    let fixture = include_str!("../tests/data/pointer_plan_golden.json");
    let prov = include_str!("../tests/data/pointer_plan_golden.provenance.json");
    assert!(prov.contains("\"issue\": 365"));
    assert!(
        prov.contains("\"fixture_path\": \"native/ui_core/tests/data/pointer_plan_golden.json\"")
    );
    assert!(fixture.contains("\"autocomplete_item_wins_over_tab_strip\""));
    assert!(fixture.contains("\"pane_title_wins_over_gumball_and_selection\""));
    assert!(fixture.contains("\"osnap_panel_outside_view3d_claims\""));
    assert!(fixture.contains("\"status_bar_outside_view3d_passes_through\""));
    assert!(fixture.contains("\"pending_menu_release_consumes_without_falling_through\""));

    // Cross-check the recorded Python outcomes against Rust pointer_plan.
    let in_vp = PTR_IN_VIEW3D | PTR_HAS_REGION | PTR_HAS_SPACE;
    let lmb = Event::press(Key::LeftMouse);

    // Recorded: autocomplete_item_wins_over_tab_strip -> feed_line:Line, RUNNING_MODAL (no viewport_tab_click)
    assert!(fixture.contains("\"feed_line:Line\""));
    assert_eq!(
        ptr_stages(
            PointerPhase::ModalPointer,
            lmb,
            in_vp | PTR_COMPLETION_ITEM | PTR_VIEWPORT_TAB
        )
        .last(),
        Some(&PointerStage::CompletionItem)
    );
    // Recorded: pane_title_wins_over_gumball_and_selection -> title_click, RUNNING_MODAL (no gumball_begin)
    assert!(fixture.contains("\"title_click\""));
    assert_eq!(
        ptr_stages(PointerPhase::ModalPointer, lmb, in_vp | PTR_PANE_TITLE).last(),
        Some(&PointerStage::PaneTitle)
    );
    // Recorded: osnap_panel_outside_view3d_claims -> osnap_click, RUNNING_MODAL
    assert!(fixture.contains("\"osnap_click\""));
    assert_eq!(
        ptr_stages(PointerPhase::ModalPointer, lmb, PTR_OSNAP_PANEL).last(),
        Some(&PointerStage::OsnapPanel)
    );
    // Recorded: status_bar_outside_view3d_passes_through -> PASS_THROUGH
    assert_eq!(
        ptr_stages(PointerPhase::ModalPointer, lmb, 0).last(),
        Some(&PointerStage::PassThrough)
    );
    // Recorded: pending_menu_release_consumes_without_falling_through -> flush_pending_menu, RUNNING_MODAL
    assert!(fixture.contains("\"flush_pending_menu\""));
    assert_eq!(
        ptr_stages(
            PointerPhase::ModalPointer,
            Event::new(Key::LeftMouse, Value::Release),
            PTR_PENDING_MENU
        ),
        vec![PointerStage::OpenPendingMenu]
    );
}

#[test]
fn pointer_plan_overhead() {
    use crate::modal_ffi::{narwhal_ui_pointer_plan, ModalStage};
    let n = 200_000u32;
    let mut out = [ModalStage::default(); POINTER_PLAN_CAPACITY];
    let mut count = 0usize;
    let mut sink = 0u32;
    let start = Instant::now();
    for i in 0..n {
        let hits = PTR_IN_VIEW3D | PTR_HAS_REGION | PTR_HAS_SPACE | ((i as u64 & 1) << 15);
        let rc = unsafe {
            narwhal_ui_pointer_plan(
                PointerPhase::ModalPointer as u32,
                b"LEFTMOUSE".as_ptr(),
                9,
                b"PRESS".as_ptr(),
                5,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                0,
                hits,
                out.as_mut_ptr(),
                POINTER_PLAN_CAPACITY,
                &mut count,
            )
        };
        sink = sink.wrapping_add(rc + count as u32 + out[0].kind);
    }
    let ffi_ns = start.elapsed().as_nanos() as f64 / f64::from(n);
    println!("POINTER_PLAN_OVERHEAD ffi_ns={ffi_ns:.1} sink={sink}");
    assert!(ffi_ns < 20_000.0);
}
