//! Modal event routing policy (#211): normalized events in, validated actions out.
//!
//! The host (Blender) only snapshots an event and the few booleans this policy reads,
//! then executes the returned action. Every rule cites the measured Python branch it
//! replaces or specifies, in `narwhal3d/ui.py` / `narwhal3d/shell_input.py` at public
//! main fe355b0e. See ROUTING.md for the ABI and what is (not yet) host-integrated.
//!
//! MEASURED (Blender 5.2.2 `bpy.types.Event` RNA, headless): event values are
//! ANY/PRESS/RELEASE/CLICK/DOUBLE_CLICK/CLICK_DRAG/NOTHING -- there is no `REPEAT`
//! value. A held key arrives as `PRESS` with `is_repeat = True`, so every Python
//! `value in ("PRESS", "REPEAT")` test is equivalent to `value == "PRESS"` and admits
//! repeats. This module models exactly that: [`Value::Press`] plus [`Event::repeat`].
use crate::editor::py_is_printable;

/// The Blender key identifiers this policy distinguishes. Everything else is `Other`
/// (its typed text, if any, still routes through [`Text`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Other,
    Ret,
    NumpadEnter,
    Tab,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    BackSpace,
    Del,
    Space,
    Insert,
    F2,
    A,
    C,
    V,
    X,
    Y,
    Z,
    LeftMouse,
    RightMouse,
    MiddleMouse,
    MouseMove,
    WheelUp,
    WheelDown,
    LeftShift,
    RightShift,
    LeftAlt,
    RightAlt,
    WindowDeactivate,
    Timer,
}

impl Key {
    /// Parse a Blender `event.type` identifier (ASCII bytes).
    pub fn parse(name: &[u8]) -> Key {
        match name {
            b"RET" => Key::Ret,
            b"NUMPAD_ENTER" => Key::NumpadEnter,
            b"TAB" => Key::Tab,
            b"ESC" => Key::Esc,
            b"UP_ARROW" => Key::Up,
            b"DOWN_ARROW" => Key::Down,
            b"LEFT_ARROW" => Key::Left,
            b"RIGHT_ARROW" => Key::Right,
            b"HOME" => Key::Home,
            b"END" => Key::End,
            b"BACK_SPACE" => Key::BackSpace,
            b"DEL" => Key::Del,
            b"SPACE" => Key::Space,
            b"INSERT" => Key::Insert,
            b"F2" => Key::F2,
            b"A" => Key::A,
            b"C" => Key::C,
            b"V" => Key::V,
            b"X" => Key::X,
            b"Y" => Key::Y,
            b"Z" => Key::Z,
            b"LEFTMOUSE" => Key::LeftMouse,
            b"RIGHTMOUSE" => Key::RightMouse,
            b"MIDDLEMOUSE" => Key::MiddleMouse,
            b"MOUSEMOVE" | b"INBETWEEN_MOUSEMOVE" => Key::MouseMove,
            b"WHEELUPMOUSE" => Key::WheelUp,
            b"WHEELDOWNMOUSE" => Key::WheelDown,
            b"LEFT_SHIFT" => Key::LeftShift,
            b"RIGHT_SHIFT" => Key::RightShift,
            b"LEFT_ALT" => Key::LeftAlt,
            b"RIGHT_ALT" => Key::RightAlt,
            b"WINDOW_DEACTIVATE" => Key::WindowDeactivate,
            _ if name.starts_with(b"TIMER") => Key::Timer,
            _ => Key::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    Press,
    Release,
    DoubleClick,
    /// ANY/CLICK/CLICK_DRAG/NOTHING: never a keyboard edit or a release to suppress.
    Other,
}

impl Value {
    pub fn parse(name: &[u8]) -> Value {
        match name {
            b"PRESS" => Value::Press,
            b"RELEASE" => Value::Release,
            b"DOUBLE_CLICK" => Value::DoubleClick,
            _ => Value::Other,
        }
    }
}

/// Classification of one of Blender's two text payloads (`unicode`, `ascii`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Text {
    /// Empty string (Python falsy).
    Absent,
    /// Non-empty and `str.isprintable()`.
    Printable,
    /// Non-empty but `str.isprintable()` is false.
    Control,
}

impl Text {
    /// `str.isprintable()` over all code points with the selected Unicode table.
    pub fn classify(text: &[u32], unicode16: bool) -> Text {
        if text.is_empty() {
            return Text::Absent;
        }
        let printable = |c: u32| {
            if unicode16 {
                c <= crate::editor::MAX_CODE_POINT
                    && !crate::editor::in_ranges(crate::unicode16::NONPRINTABLE, c)
            } else {
                py_is_printable(c)
            }
        };
        if text.iter().all(|&c| printable(c)) {
            Text::Printable
        } else {
            Text::Control
        }
    }
}

/// Modifier and repeat bits, shared with the C ABI.
pub const CTRL: u32 = 1;
pub const SHIFT: u32 = 2;
pub const ALT: u32 = 4;
pub const OSKEY: u32 = 8;
pub const REPEAT: u32 = 16;

/// A normalized Blender event. Coordinates are not part of routing policy: hit tests
/// stay with the host and are expressed as [`Stage::Offer`] steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub key: Key,
    pub value: Value,
    pub mods: u32,
    pub unicode: Text,
    pub ascii: Text,
}

impl Event {
    pub fn new(key: Key, value: Value) -> Event {
        Event {
            key,
            value,
            mods: 0,
            unicode: Text::Absent,
            ascii: Text::Absent,
        }
    }
    pub fn press(key: Key) -> Event {
        Event::new(key, Value::Press)
    }
    pub fn with(mut self, mods: u32) -> Event {
        self.mods |= mods;
        self
    }
    pub fn text(mut self, unicode: Text, ascii: Text) -> Event {
        self.unicode = unicode;
        self.ascii = ascii;
        self
    }
    pub fn ctrl(&self) -> bool {
        self.mods & CTRL != 0
    }
    pub fn shift(&self) -> bool {
        self.mods & SHIFT != 0
    }
    pub fn alt(&self) -> bool {
        self.mods & ALT != 0
    }
    pub fn oskey(&self) -> bool {
        self.mods & OSKEY != 0
    }
    pub fn repeat(&self) -> bool {
        self.mods & REPEAT != 0
    }
    fn is_press(&self) -> bool {
        self.value == Value::Press
    }

    /// Translate a normalized `host_core` `NhInputEvent` (ABI 1) directly into a
    /// routing [`Event`] without Python or Blender string identifiers (#216).
    ///
    /// Returns `None` if `kind`, `value`, `modifiers`, or `text_utf8` violates the
    /// `host_core::input` contract (unknown modifier bits, invalid/multi-scalar/control
    /// UTF-8, or text attached to a non-key-press event).
    pub fn from_native_input(
        kind: u32,
        value: u32,
        code: u32,
        modifiers: u32,
        text_utf8: &[u8],
        unicode16: bool,
    ) -> Option<Event> {
        // host_core::input constants (ABI 1): SHIFT=1, CTRL=2, ALT=4, META=8, HYPER=16.
        // Note: SHIFT and CTRL are transposed relative to routing::{CTRL=1, SHIFT=2}.
        const NH_KIND_KEY: u32 = 1;
        const NH_KIND_BUTTON: u32 = 2;
        const NH_KIND_MOTION: u32 = 3;
        const NH_KIND_WHEEL: u32 = 4;
        const NH_KIND_FOCUS: u32 = 5;
        const NH_VAL_NONE: u32 = 0;
        const NH_VAL_PRESS: u32 = 1;
        const NH_VAL_RELEASE: u32 = 2;
        const NH_VAL_REPEAT: u32 = 3;
        const NH_VAL_DOUBLE: u32 = 4;
        const NH_MOD_ALL: u32 = 1 | 2 | 4 | 8 | 16;

        if modifiers & !NH_MOD_ALL != 0 {
            return None;
        }
        let mut mods = 0u32;
        if modifiers & 1 != 0 {
            mods |= SHIFT;
        }
        if modifiers & 2 != 0 {
            mods |= CTRL;
        }
        if modifiers & 4 != 0 {
            mods |= ALT;
        }
        if modifiers & 8 != 0 {
            mods |= OSKEY;
        }

        let (unicode, ascii) = if text_utf8.is_empty() {
            (Text::Absent, Text::Absent)
        } else {
            if kind != NH_KIND_KEY || !matches!(value, NH_VAL_PRESS | NH_VAL_REPEAT) {
                return None;
            }
            let s = std::str::from_utf8(text_utf8).ok()?;
            let mut chars = s.chars();
            let ch = chars.next()?;
            if chars.next().is_some() || ch.is_control() {
                return None;
            }
            let cp = [ch as u32];
            let uni = Text::classify(&cp, unicode16);
            let asc = if ch.is_ascii() { uni } else { Text::Absent };
            (uni, asc)
        };

        let (key, val) = match kind {
            NH_KIND_KEY => {
                let val = match value {
                    NH_VAL_PRESS => Value::Press,
                    NH_VAL_RELEASE => Value::Release,
                    NH_VAL_REPEAT => {
                        mods |= REPEAT;
                        Value::Press
                    }
                    _ => return None,
                };
                let key = match code {
                    0x100 => Key::Esc,
                    0x101 => Key::Ret,
                    0x102 => Key::Tab,
                    0x103 => Key::BackSpace,
                    0x104 => Key::Del,
                    0x105 => Key::Insert,
                    0x106 => Key::Home,
                    0x107 => Key::End,
                    0x10A => Key::Left,
                    0x10B => Key::Right,
                    0x10C => Key::Up,
                    0x10D => Key::Down,
                    0x111 => Key::F2,
                    0x130 => Key::LeftShift,
                    0x131 => Key::RightShift,
                    0x134 => Key::LeftAlt,
                    0x135 => Key::RightAlt,
                    0x14F => Key::NumpadEnter,
                    0x20 => Key::Space,
                    0x41 => Key::A,
                    0x43 => Key::C,
                    0x56 => Key::V,
                    0x58 => Key::X,
                    0x59 => Key::Y,
                    0x5A => Key::Z,
                    _ => Key::Other,
                };
                (key, val)
            }
            NH_KIND_BUTTON => {
                let val = match value {
                    NH_VAL_PRESS => Value::Press,
                    NH_VAL_RELEASE => Value::Release,
                    NH_VAL_DOUBLE => Value::DoubleClick,
                    _ => return None,
                };
                let key = match code {
                    1 => Key::LeftMouse,
                    2 => Key::MiddleMouse,
                    3 => Key::RightMouse,
                    4..=7 => Key::Other,
                    _ => return None,
                };
                (key, val)
            }
            NH_KIND_MOTION => {
                if value != NH_VAL_NONE || code != 0 {
                    return None;
                }
                (Key::MouseMove, Value::Other)
            }
            NH_KIND_WHEEL => {
                if value != NH_VAL_PRESS {
                    return None;
                }
                let key = match code {
                    1 => Key::WheelUp,
                    2 => Key::WheelDown,
                    3..=4 => Key::Other,
                    _ => return None,
                };
                (key, Value::Press)
            }
            NH_KIND_FOCUS => {
                if code != 0 {
                    return None;
                }
                match value {
                    NH_VAL_PRESS => (Key::Other, Value::Other),
                    NH_VAL_RELEASE => (Key::WindowDeactivate, Value::Other),
                    _ => return None,
                }
            }
            _ => return None,
        };

        Some(Event {
            key,
            value: val,
            mods,
            unicode,
            ascii,
        })
    }
}

// --------------------------------------------------------------------------------
// Command line (host-integrated through shell_input.route)
// --------------------------------------------------------------------------------

/// Snapshot bits for the command line, shared with the C ABI.
/// `_console_focus` (ui.py:11791): the last left click landed in the command bar.
pub const CONSOLE_FOCUSED: u32 = 1;
/// `bool(st.input_buffer)`.
pub const CONSOLE_HAS_TEXT: u32 = 2;
/// `bool(st.input_buffer.strip())`.
pub const CONSOLE_NONBLANK: u32 = 4;
/// `st.active_command is not None`.
pub const CONSOLE_ACTIVE_COMMAND: u32 = 8;
/// `bool(st.last_command)`.
pub const CONSOLE_LAST_COMMAND: u32 = 16;
/// Route only the modal's tail (ui.py:10224-10310), which runs after the capture and
/// pointer branches; the head keys (Enter/Space/Esc/Tab, ui.py:9422-9527) were offered
/// earlier in the same modal call.
pub const CONSOLE_TAIL: u32 = 32;
pub const CONSOLE_SNAPSHOT_MASK: u32 = 63;

/// What the command line does with an event. Discriminants are the C ABI codes.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleAction {
    /// `{"PASS_THROUGH"}`: Blender's keymap/navigation sees the event.
    PassThrough = 0,
    /// ui.py:9422 Enter: accept the highlighted completion or submit the line.
    Submit = 1,
    /// ui.py:9124/9469 Space on an idle, blank line repeats the last command.
    RepeatLast = 2,
    /// ui.py:9473 Esc cancels the command; the line keeps keyboard focus.
    Escape = 3,
    /// ui.py:9504 Tab: direction lock during a pick, else completion. Always consumed.
    Tab = 4,
    SelectAll = 5,
    Copy = 6,
    Cut = 7,
    Paste = 8,
    Left = 9,
    Right = 10,
    Home = 11,
    End = 12,
    Backspace = 13,
    Delete = 14,
    /// Insert the event's text at the caret; [`ConsoleRoute::text`] names the payload.
    Insert = 15,
    /// ui.py:10240 Up: completion highlight up, else history recall.
    Up = 16,
    /// ui.py:10258 Down: completion highlight down, else clear the line.
    Down = 17,
    /// ui.py:10273 drop the LAST character regardless of caret (reached only when the
    /// field editor declined the key, e.g. Ctrl+Backspace).
    TrimLast = 18,
    /// ui.py:10287 Ctrl+Z.
    Undo = 19,
    /// ui.py:10287 Ctrl+Y or Ctrl+Shift+Z.
    Redo = 20,
    /// ui.py:10300 append `event.ascii` at the END of the line (not at the caret).
    AppendAscii = 21,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextSource {
    None,
    Unicode,
    Ascii,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleRoute {
    pub action: ConsoleAction,
    /// Extend the selection (Shift with Left/Right/Home/End).
    pub select: bool,
    /// Which event payload Insert/AppendAscii consumes.
    pub text: TextSource,
    /// Shift was held on Submit: the Gumball numeric prompt reverses (ui.py:9455).
    pub shift: bool,
}

impl ConsoleRoute {
    fn of(action: ConsoleAction) -> ConsoleRoute {
        ConsoleRoute {
            action,
            select: false,
            text: TextSource::None,
            shift: false,
        }
    }
    pub fn consumes(&self) -> bool {
        self.action != ConsoleAction::PassThrough
    }
}

/// The command line's keyboard routing, in the modal's measured order.
pub fn console_route(e: &Event, snapshot: u32) -> ConsoleRoute {
    use ConsoleAction as A;
    let has = |bit: u32| snapshot & bit != 0;
    let press = e.is_press();
    if !has(CONSOLE_TAIL) {
        // ui.py:9422 -- no modifier or repeat filter: a held Enter re-submits, and
        // NUMPAD_ENTER is not this branch (it reaches the tail and passes through).
        if press && e.key == Key::Ret {
            return ConsoleRoute {
                shift: e.shift(),
                ..ConsoleRoute::of(A::Submit)
            };
        }
        // ui.py:9124 `_repeat_last_from_space`: PRESS (so repeats too), any modifiers.
        if press
            && e.key == Key::Space
            && !has(CONSOLE_ACTIVE_COMMAND)
            && !has(CONSOLE_NONBLANK)
            && has(CONSOLE_LAST_COMMAND)
        {
            return ConsoleRoute::of(A::RepeatLast);
        }
        if press && e.key == Key::Esc {
            return ConsoleRoute::of(A::Escape); // ui.py:9473
        }
        if press && e.key == Key::Tab {
            return ConsoleRoute::of(A::Tab); // ui.py:9504
        }
    }
    // ui.py:10226: Delete belongs to the document keymap unless there is text or the
    // field owns focus; unfocused Ctrl shortcuts belong to the document.
    let text_delete = e.key != Key::Del || has(CONSOLE_FOCUSED) || has(CONSOLE_HAS_TEXT);
    if (!e.ctrl() || has(CONSOLE_FOCUSED)) && text_delete {
        if let Some(route) = field_edit(e) {
            return route;
        }
    }
    if press && e.key == Key::Up {
        return ConsoleRoute::of(A::Up);
    }
    if press && e.key == Key::Down {
        return ConsoleRoute::of(A::Down);
    }
    if press && e.key == Key::BackSpace {
        return ConsoleRoute::of(A::TrimLast);
    }
    if press && e.ctrl() && matches!(e.key, Key::Z | Key::Y) {
        let redo = e.key == Key::Y || e.shift();
        return ConsoleRoute::of(if redo { A::Redo } else { A::Undo });
    }
    if press && e.ascii == Text::Printable && !e.ctrl() && !e.alt() {
        return ConsoleRoute {
            text: TextSource::Ascii,
            ..ConsoleRoute::of(A::AppendAscii)
        };
    }
    ConsoleRoute::of(A::PassThrough)
}

/// shell_input.py `handle` key classification (fe355b0e shell_input.py:39-91).
fn field_edit(e: &Event) -> Option<ConsoleRoute> {
    use ConsoleAction as A;
    if !e.is_press() {
        return None;
    }
    if matches!(
        e.key,
        Key::Ret | Key::NumpadEnter | Key::Tab | Key::Esc | Key::Up | Key::Down
    ) {
        return None;
    }
    if e.alt() || e.oskey() {
        return None;
    }
    let select = e.shift();
    let action = if e.ctrl() {
        match e.key {
            Key::A => A::SelectAll,
            Key::C => A::Copy,
            Key::X => A::Cut,
            Key::V => A::Paste,
            _ => return None,
        }
    } else {
        match e.key {
            Key::Left => A::Left,
            Key::Right => A::Right,
            Key::Home => A::Home,
            Key::End => A::End,
            Key::BackSpace => A::Backspace,
            Key::Del => A::Delete,
            _ => {
                // `event.unicode or event.ascii`: unicode wins whenever non-empty, even
                // when it is a control character (then nothing is typed).
                let (class, source) = match e.unicode {
                    Text::Absent => (e.ascii, TextSource::Ascii),
                    other => (other, TextSource::Unicode),
                };
                if class != Text::Printable {
                    return None;
                }
                return Some(ConsoleRoute {
                    text: source,
                    ..ConsoleRoute::of(A::Insert)
                });
            }
        }
    };
    let select = select && matches!(action, A::Left | A::Right | A::Home | A::End);
    Some(ConsoleRoute {
        select,
        ..ConsoleRoute::of(action)
    })
}

// --------------------------------------------------------------------------------
// Focused text fields (adapter-ready; not yet host-integrated)
// --------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    /// ui.py:9222 in-place layer rename.
    LayerRename,
    /// ui.py:9242 Layers search filter.
    LayerSearch,
    /// ui.py:9298 AI chat input.
    AiChat,
    /// ui.py:9342 Bug Report box.
    BugReport,
    /// ui.py:9375 Print dialog fields.
    PrintDialog,
}

/// The edit kinds the host field handlers accept (the Python `kind` strings).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKey {
    Enter,
    Submit,
    Esc,
    Tab,
    Insert,
    Back,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    SelectAll,
    Copy,
    Cut,
    Paste,
    Char(TextSource),
    /// Consumed without an edit (AI chat: a held or modified Enter).
    Swallow,
}

/// Map an event for a focused field. `None` means the field does not claim it and the
/// modal continues to the next owner.
pub fn field_key(field: Field, e: &Event) -> Option<FieldKey> {
    use FieldKey as K;
    if !e.is_press() {
        return None; // `value in ("PRESS", "REPEAT")` (no REPEAT value exists)
    }
    let common = match e.key {
        Key::BackSpace => Some(K::Back),
        Key::Del => Some(K::Delete),
        Key::Left => Some(K::Left),
        Key::Right => Some(K::Right),
        Key::Home => Some(K::Home),
        Key::End => Some(K::End),
        Key::Esc => Some(K::Esc),
        _ => None,
    };
    // Which payload each handler types: AI uses unicode, the others ascii.
    let (payload, source) = match field {
        Field::AiChat => (e.unicode, TextSource::Unicode),
        _ => (e.ascii, TextSource::Ascii),
    };
    let typed = (payload == Text::Printable && !e.ctrl() && !e.alt()).then_some(K::Char(source));
    match field {
        Field::LayerRename | Field::LayerSearch => {
            let rename = field == Field::LayerRename;
            let mapped = match e.key {
                Key::Ret | Key::NumpadEnter => Some(K::Enter),
                Key::Tab if rename => Some(K::Tab),
                Key::Insert if rename => Some(K::Insert),
                _ => common,
            };
            mapped.or(match (e.ctrl(), e.key) {
                (true, Key::A) => Some(K::SelectAll),
                (true, Key::V) => Some(K::Paste),
                _ => typed,
            })
        }
        Field::AiChat => {
            if matches!(e.key, Key::Ret | Key::NumpadEnter) {
                // ui.py:9302: Alt/OS/Ctrl+Shift Enter and a HELD plain Enter are
                // swallowed; Shift+Enter is a newline (repeats allowed).
                if e.alt() || e.oskey() || (e.ctrl() && e.shift()) {
                    return Some(K::Swallow);
                }
                return Some(if e.shift() {
                    K::Enter
                } else if !e.repeat() {
                    K::Submit
                } else {
                    K::Swallow
                });
            }
            ai_or_bug(e, common, typed)
        }
        Field::BugReport => {
            if matches!(e.key, Key::Ret | Key::NumpadEnter) {
                return Some(if e.ctrl() { K::Submit } else { K::Enter }); // ui.py:9348
            }
            ai_or_bug(e, common, typed)
        }
        Field::PrintDialog => {
            // ui.py:9382 kmap, then Ctrl A/C/X/V, then printable ascii.
            let mapped = match e.key {
                Key::Ret | Key::NumpadEnter => Some(K::Enter),
                Key::Tab => Some(K::Tab),
                _ => common,
            };
            mapped
                .or(if e.ctrl() {
                    match e.key {
                        Key::A => Some(K::SelectAll),
                        Key::C => Some(K::Copy),
                        Key::X => Some(K::Cut),
                        Key::V => Some(K::Paste),
                        _ => None,
                    }
                } else {
                    None
                })
                .or(typed)
        }
    }
}

fn ai_or_bug(e: &Event, common: Option<FieldKey>, typed: Option<FieldKey>) -> Option<FieldKey> {
    use FieldKey as K;
    let motion = match e.key {
        Key::Up => Some(K::Up),
        Key::Down => Some(K::Down),
        _ => None,
    };
    common.or(motion).or(match (e.ctrl(), e.key) {
        (true, Key::A) => Some(K::SelectAll),
        (true, Key::C) => Some(K::Copy),
        (true, Key::X) => Some(K::Cut),
        (true, Key::V) => Some(K::Paste),
        _ => typed,
    })
}

// --------------------------------------------------------------------------------
// Modal owner order, captures and release suppression (adapter-ready)
// --------------------------------------------------------------------------------

/// Snapshot bits for [`plan`]: which owners are live this modal call.
pub const EXIT_CONFIRM: u32 = 1;
pub const LAYER_RENAME: u32 = 1 << 1;
pub const LAYER_SEARCH: u32 = 1 << 2;
pub const FLYOUT_OPEN: u32 = 1 << 3;
pub const AI_DRAG: u32 = 1 << 4;
pub const AI_FOCUS: u32 = 1 << 5;
pub const BUG_DRAG: u32 = 1 << 6;
pub const BUG_FOCUS: u32 = 1 << 7;
pub const PRINT_DIALOG: u32 = 1 << 8;
pub const GUMBALL_DRAG: u32 = 1 << 9;
pub const RELOCATE: u32 = 1 << 10;
pub const CP_DRAG: u32 = 1 << 11;
pub const TRIM_DRAG: u32 = 1 << 12;
pub const SEL_DRAG: u32 = 1 << 13;
pub const PENDING_MENU: u32 = 1 << 14;
pub const GIZMO_DRAG: u32 = 1 << 15;

/// Pointer-owning gestures. Each holds the mouse until its end event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capture {
    AiDrag,
    BugDrag,
    Gumball,
    Relocate,
    ControlPoint,
    Trim,
    Selection,
    Gizmo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureStep {
    Move,
    /// The gesture ends on this event (host commits it).
    End,
    /// Gumball: Alt tap/hold copy toggle, ui.py:9533/9546.
    AltPress,
    AltRelease,
    /// Gumball: Shift re-decides the drag mode immediately, ui.py:9559.
    ShiftChange,
    /// Relocate: Esc/RMB puts the widget back, ui.py:9602.
    Cancel,
    /// Relocate: the arming double-click's release or the commit's release means
    /// nothing and must not reach selection, ui.py:9596.
    SwallowRelease,
}

/// Modal routing stage. `Offer*` steps need a host decision (popup owners or a hit
/// test); if the host declines, it continues with the next planned stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// ui.py:9191 Esc cancels a pending exit confirmation.
    CancelExit,
    /// ui.py:9198-9216 popup/chrome owners, in order: rebuild popup, AI settings popup,
    /// selection menu, title double-click, shell popup (also shields releases while
    /// closed), edge radius, shell chrome. Always offered first.
    OfferPopups,
    Field(Field, FieldKey),
    /// ui.py:9258 RMB/F2 on a layer row (hit test).
    OfferLayerRow,
    /// ui.py:9269 sidebar flyout: Esc/RMB close; LMB press inside is claimed; an
    /// outside press closes it AND continues (click-through, no release suppression).
    Flyout(FlyoutStep),
    /// ui.py:9287 right dock / shell band right click (hit test).
    OfferDockClick,
    Capture(Capture, CaptureStep),
    /// ui.py:9375 print dialog: mouse move updates and passes through.
    PrintMove,
    /// ui.py:9379 print dialog: LMB release ends its slider drag, then continues.
    PrintRelease,
    /// ui.py:9407 print dialog click/wheel (hit test).
    OfferPrintPointer,
    Console(ConsoleAction),
    /// ui.py:9681 a menu armed by a press opens on the release.
    OpenPendingMenu,
    /// ui.py:9696-10222 wheel / left press / hover chain (hit tests, host-side).
    OfferPointer,
    PassThrough,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlyoutStep {
    Close,
    /// LMB press: if it hit an item or the panel, claim; else close and continue.
    OfferClick,
}

/// Max stages any one event plans.
pub const PLAN_CAPACITY: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    stages: [Stage; PLAN_CAPACITY],
    len: usize,
}

impl Plan {
    fn new() -> Plan {
        Plan {
            stages: [Stage::PassThrough; PLAN_CAPACITY],
            len: 0,
        }
    }
    fn push(&mut self, stage: Stage) {
        // Capacity is a static property of `plan`; a test asserts the bound.
        self.stages[self.len] = stage;
        self.len += 1;
    }
    pub fn stages(&self) -> &[Stage] {
        &self.stages[..self.len]
    }
    /// True for stages that consume unconditionally (the host stops there).
    pub fn is_terminal(stage: &Stage) -> bool {
        !matches!(
            stage,
            Stage::OfferPopups
                | Stage::OfferLayerRow
                | Stage::OfferDockClick
                | Stage::OfferPrintPointer
                | Stage::OfferPointer
                | Stage::Flyout(FlyoutStep::OfferClick)
                | Stage::PrintRelease
        )
    }
}

/// The ordered owners that may claim `e`, ending at the first unconditional one.
/// Pure: the host supplies `owners` (live-owner bits) and `console` snapshot bits.
pub fn plan(e: &Event, owners: u32, console: u32) -> Plan {
    let has = |bit: u32| owners & bit != 0;
    let mut p = Plan::new();
    macro_rules! stage {
        ($s:expr) => {{
            let s = $s;
            p.push(s);
            if Plan::is_terminal(&s) {
                return p;
            }
        }};
    }
    let press = e.is_press();
    let release = e.value == Value::Release;
    if press && e.key == Key::Esc && has(EXIT_CONFIRM) {
        stage!(Stage::CancelExit);
    }
    stage!(Stage::OfferPopups);
    if has(LAYER_RENAME) {
        if let Some(k) = field_key(Field::LayerRename, e) {
            stage!(Stage::Field(Field::LayerRename, k));
        }
    }
    if has(LAYER_SEARCH) {
        if let Some(k) = field_key(Field::LayerSearch, e) {
            stage!(Stage::Field(Field::LayerSearch, k));
        }
    }
    if press && matches!(e.key, Key::RightMouse | Key::F2) {
        stage!(Stage::OfferLayerRow);
    }
    if has(FLYOUT_OPEN) && press {
        if matches!(e.key, Key::Esc | Key::RightMouse) {
            stage!(Stage::Flyout(FlyoutStep::Close));
        }
        if e.key == Key::LeftMouse {
            stage!(Stage::Flyout(FlyoutStep::OfferClick));
        }
    }
    // ui.py:3062/3079: both dock claimants test RIGHTMOUSE of ANY value (press and
    // release), so Blender's native context menu never opens on the band.
    if e.key == Key::RightMouse {
        stage!(Stage::OfferDockClick);
    }
    if has(AI_DRAG) {
        if e.key == Key::MouseMove {
            stage!(Stage::Capture(Capture::AiDrag, CaptureStep::Move));
        }
        if e.key == Key::LeftMouse && release {
            stage!(Stage::Capture(Capture::AiDrag, CaptureStep::End));
        }
    }
    if has(AI_FOCUS) {
        if let Some(k) = field_key(Field::AiChat, e) {
            stage!(Stage::Field(Field::AiChat, k));
        }
    }
    if has(BUG_DRAG) {
        if e.key == Key::MouseMove {
            stage!(Stage::Capture(Capture::BugDrag, CaptureStep::Move));
        }
        if e.key == Key::LeftMouse && release {
            stage!(Stage::Capture(Capture::BugDrag, CaptureStep::End));
        }
    }
    if has(BUG_FOCUS) {
        if let Some(k) = field_key(Field::BugReport, e) {
            stage!(Stage::Field(Field::BugReport, k));
        }
    }
    if has(PRINT_DIALOG) {
        if e.key == Key::MouseMove {
            stage!(Stage::PrintMove);
        }
        if e.key == Key::LeftMouse && release {
            stage!(Stage::PrintRelease);
        }
        if let Some(k) = field_key(Field::PrintDialog, e) {
            stage!(Stage::Field(Field::PrintDialog, k));
        }
        if press
            && matches!(
                e.key,
                Key::LeftMouse | Key::RightMouse | Key::WheelUp | Key::WheelDown
            )
        {
            stage!(Stage::OfferPrintPointer);
        }
    }
    let head = console_route(e, console & !CONSOLE_TAIL);
    if matches!(
        head.action,
        ConsoleAction::Submit
            | ConsoleAction::RepeatLast
            | ConsoleAction::Escape
            | ConsoleAction::Tab
    ) {
        stage!(Stage::Console(head.action));
    }
    if let Some(step) = capture_step(e, owners) {
        stage!(step);
    }
    if has(PENDING_MENU) && e.key == Key::LeftMouse && release {
        stage!(Stage::OpenPendingMenu);
    }
    if matches!(
        e.key,
        Key::WheelUp
            | Key::WheelDown
            | Key::LeftMouse
            | Key::MouseMove
            | Key::LeftShift
            | Key::RightShift
    ) {
        stage!(Stage::OfferPointer);
    }
    let tail = console_route(e, console | CONSOLE_TAIL);
    stage!(if tail.consumes() {
        Stage::Console(tail.action)
    } else {
        Stage::PassThrough
    });
    p
}

/// ui.py:9529-9679, in order; at most one gesture is live at a time.
fn capture_step(e: &Event, owners: u32) -> Option<Stage> {
    use CaptureStep as S;
    let has = |bit: u32| owners & bit != 0;
    let (press, release) = (e.is_press(), e.value == Value::Release);
    let lmb_release = e.key == Key::LeftMouse && release;
    let cap = |c, s| Some(Stage::Capture(c, s));
    if has(GUMBALL_DRAG) {
        match e.key {
            Key::LeftAlt | Key::RightAlt if press => return cap(Capture::Gumball, S::AltPress),
            Key::LeftAlt | Key::RightAlt if release => return cap(Capture::Gumball, S::AltRelease),
            Key::MouseMove => return cap(Capture::Gumball, S::Move),
            Key::LeftShift | Key::RightShift if press || release => {
                return cap(Capture::Gumball, S::ShiftChange)
            }
            _ if lmb_release => return cap(Capture::Gumball, S::End),
            _ => {}
        }
    }
    if has(RELOCATE) {
        match e.key {
            Key::MouseMove => return cap(Capture::Relocate, S::Move),
            Key::LeftMouse if press => return cap(Capture::Relocate, S::End),
            Key::LeftMouse if release => return cap(Capture::Relocate, S::SwallowRelease),
            Key::Esc | Key::RightMouse if press => return cap(Capture::Relocate, S::Cancel),
            _ => {}
        }
    }
    if has(GIZMO_DRAG) {
        if e.key == Key::MouseMove {
            return cap(Capture::Gizmo, S::Move);
        }
        if lmb_release {
            return cap(Capture::Gizmo, S::End);
        }
    }
    for (bit, capture) in [
        (CP_DRAG, Capture::ControlPoint),
        (TRIM_DRAG, Capture::Trim),
        (SEL_DRAG, Capture::Selection),
    ] {
        if has(bit) {
            if e.key == Key::MouseMove {
                return cap(capture, S::Move);
            }
            if lmb_release {
                return cap(capture, S::End);
            }
        }
    }
    None
}

/// Most names a guard holds: the popup's own `MAX_GUARDS` (512) plus the in-flight key,
/// rounded up. Blender event identifiers are short; names are at most 64 bytes.
pub const GUARD_CAPACITY: usize = 1024;
pub const GUARD_NAME_LIMIT: usize = 64;

/// Keys whose RELEASE must not reach anyone else, keyed by the Blender `event.type`
/// name (any key, not only [`Key`]). MEASURED semantics of the shell_popup failure
/// escrow (`shell_popup.py:68-197` at fe355b0e):
/// * an event of an escrowed key is swallowed whatever its value (a held key's
///   repeat PRESS too); its RELEASE also disarms it, so it is swallowed once;
/// * WINDOW_DEACTIVATE clears everything (the releases will never arrive);
/// * after an owner fails, its native guards are adopted, minus the key whose
///   RELEASE was in flight, plus the in-flight PRESS when the popup was open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseGuard {
    keys: std::collections::BTreeSet<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guarded {
    /// Not ours: continue routing.
    Pass,
    /// An escrowed key: swallow the event.
    Suppress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardFull;

impl ReleaseGuard {
    /// Arm one name. Empty or over-long names are an argument error.
    pub fn arm(&mut self, name: &[u8]) -> Result<(), GuardFull> {
        if name.is_empty() || name.len() > GUARD_NAME_LIMIT {
            return Err(GuardFull);
        }
        if !self.keys.contains(name) {
            if self.keys.len() >= GUARD_CAPACITY {
                return Err(GuardFull);
            }
            self.keys.insert(name.to_vec());
        }
        Ok(())
    }

    /// shell_popup.py:191: a PRESS/DOUBLE_CLICK the failed owner consumed and whose
    /// release would otherwise reach a picker. Timers, wheels, moves, trackpad and
    /// window events have no release.
    pub fn press_escrows(name: &[u8], value: Value) -> bool {
        matches!(value, Value::Press | Value::DoubleClick)
            && !name.starts_with(b"TIMER")
            && !name.starts_with(b"WHEEL")
            && !matches!(
                name,
                b"WINDOW_DEACTIVATE"
                    | b"MOUSEMOVE"
                    | b"INBETWEEN_MOUSEMOVE"
                    | b"TRACKPADPAN"
                    | b"TRACKPADZOOM"
                    | b"MOUSEROTATE"
                    | b"MOUSESMARTZOOM"
            )
    }

    /// Adopt a failed holder's pending guards (shell_popup.py:186-196 and :84-86).
    /// `event` is the in-flight event, if the failure happened while handling one.
    pub fn adopt<'a>(
        &mut self,
        pending: impl IntoIterator<Item = &'a [u8]>,
        event: Option<(&[u8], Value, bool)>,
    ) -> Result<(), GuardFull> {
        let releasing = event.and_then(|(k, v, _)| (v == Value::Release).then_some(k));
        for name in pending {
            if Some(name) != releasing {
                self.arm(name)?;
            }
        }
        if let Some((key, value, was_open)) = event {
            if was_open && Self::press_escrows(key, value) {
                self.arm(key)?;
            }
        }
        Ok(())
    }

    /// Filter one event BEFORE any picker sees it (shell_popup.py:169-176).
    pub fn filter(&mut self, name: &[u8], value: Value) -> Guarded {
        let guarded = self.keys.contains(name);
        if value == Value::Release {
            self.keys.remove(name);
        }
        if name == b"WINDOW_DEACTIVATE" {
            self.keys.clear();
        }
        if guarded {
            Guarded::Suppress
        } else {
            Guarded::Pass
        }
    }

    pub fn clear(&mut self) {
        self.keys.clear();
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn is_armed(&self, name: &[u8]) -> bool {
        self.keys.contains(name)
    }
}

// --------------------------------------------------------------------------------
// Pointer claim order, shell-chrome events and pending-menu release (#365)
// --------------------------------------------------------------------------------

/// Pointer-plan phase: which modal/chrome entry point is asking for an ordered plan.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerPhase {
    /// `_shell_title_doubleclick` (runs before `shell_popup.handle_event`).
    TitleDoubleClick = 0,
    /// `_shell_chrome_event` (scroll, tooltip clear, right/left chrome claims).
    ShellChrome = 1,
    /// `NARWHAL_OT_command_input.modal` pointer cascade (pending menu, tab wheel, left press).
    ModalPointer = 2,
    /// `_tool_scroll_event` (sidebar scrollbar drag / thumb / track page).
    ToolScroll = 3,
}

impl PointerPhase {
    pub fn from_u32(v: u32) -> Option<PointerPhase> {
        match v {
            0 => Some(PointerPhase::TitleDoubleClick),
            1 => Some(PointerPhase::ShellChrome),
            2 => Some(PointerPhase::ModalPointer),
            3 => Some(PointerPhase::ToolScroll),
            _ => None,
        }
    }
}

/// Snapshot/hit bits for [`pointer_plan`] (pointer ABI 1, #365).
pub const PTR_TITLE_RELEASE_GUARD: u64 = 1 << 0;
pub const PTR_TITLE_DOUBLE_CLICK_MATCH: u64 = 1 << 1;
pub const PTR_TOOL_SCROLL_DRAG: u64 = 1 << 2;
pub const PTR_TOOL_SCROLL_INDICATOR: u64 = 1 << 3;
pub const PTR_TOOL_SCROLL_TRACK: u64 = 1 << 4;
pub const PTR_TOOL_SCROLL_THUMB: u64 = 1 << 5;
pub const PTR_CMDBAR_TAB_ROW: u64 = 1 << 6;
pub const PTR_TOOL_SCROLL_VIEWPORT: u64 = 1 << 7;
pub const PTR_LAYER_SCROLL_VIEWPORT: u64 = 1 << 8;
pub const PTR_SIDEBAR_FLYOUT_ACTION: u64 = 1 << 9;
pub const PTR_SIDEBAR_ACTION: u64 = 1 << 10;
pub const PTR_CMDBAR_BODY: u64 = 1 << 11;
pub const PTR_VIEWPORT_TAB: u64 = 1 << 12;
pub const PTR_PANE_CORNER_BUTTON: u64 = 1 << 13;
pub const PTR_PANE_TITLE_ARROW: u64 = 1 << 14;
pub const PTR_PANE_TITLE: u64 = 1 << 15;
pub const PTR_PENDING_MENU: u64 = 1 << 16;
pub const PTR_LAYER_SEARCH_FOCUSED: u64 = 1 << 17;
pub const PTR_OSNAP_PANEL: u64 = 1 << 18;
pub const PTR_LEFT_HEADER: u64 = 1 << 19;
pub const PTR_RIGHT_TAB: u64 = 1 << 20;
pub const PTR_DISPLAY_PANEL: u64 = 1 << 21;
pub const PTR_PROPERTIES_DETAILS: u64 = 1 << 22;
pub const PTR_LAYER_SEARCH: u64 = 1 << 23;
pub const PTR_LAYER_MENU_BUTTON: u64 = 1 << 24;
pub const PTR_LAYER_NEW_BUTTON: u64 = 1 << 25;
pub const PTR_LAYER_RENAME_EDITING: u64 = 1 << 26;
pub const PTR_LAYER_ROW: u64 = 1 << 27;
pub const PTR_IN_VIEW3D: u64 = 1 << 28;
pub const PTR_HAS_REGION: u64 = 1 << 29;
pub const PTR_HAS_SPACE: u64 = 1 << 30;
pub const PTR_ACTIVE_COMMAND: u64 = 1 << 31;
pub const PTR_WANTS_POINT: u64 = 1 << 32;
pub const PTR_COMPLETION_ITEM: u64 = 1 << 33;
pub const PTR_COMPLETION_BOX: u64 = 1 << 34;
pub const PTR_GUMBALL_NUMERIC: u64 = 1 << 35;
pub const PTR_AT_SELECTION_STEP: u64 = 1 << 36;
pub const PTR_VIEW_CUBE: u64 = 1 << 37;
pub const PTR_VIEW_GIZMO: u64 = 1 << 38;
pub const POINTER_HIT_MASK: u64 = (1u64 << 39) - 1;

/// Ordered pointer-routing action returned by [`pointer_plan`].
///
/// Non-terminal stages (`Offer*` and side-effect stages like `UnfocusLayerSearch`,
/// `CommitLayerRename`, `ActivatePane`, `ClearLastTitleClick`, `ClearSidebarTooltip`,
/// `UpdateConsoleFocus`) execute in order; if an `Offer*` stage claims the event, the
/// host stops immediately. All other stages are terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerStage {
    PassThrough,
    // Phase 0: TitleDoubleClick
    TitleReleaseGuard,
    ClearLastTitleClick,
    TitleDoubleClick,
    // Phase 3: ToolScroll
    ToolScrollDragMove,
    ToolScrollDragEnd,
    ToolScrollThumbPress,
    ToolScrollTrackPage,
    // Phase 1: ShellChrome
    ScrollCategoryStrip { down: bool, horizontal: bool },
    ScrollToolBand { down: bool, horizontal: bool },
    ScrollLayerList { down: bool, horizontal: bool },
    ClearSidebarTooltip,
    ChromeRightFlyout,
    ChromeRightSidebar,
    UpdateConsoleFocus { focused: bool },
    ChromeViewportTab,
    ChromePaneCorner,
    ChromePaneTitleArrow,
    ChromePaneTitle,
    // Phase 2: ModalPointer
    OpenPendingMenu,
    TabStripWheel { down: bool },
    ViewWheelPassThrough,
    UnfocusLayerSearch,
    OfferCommandBar,
    OsnapPanel,
    LeftHeader,
    SidebarAction,
    RightTab,
    OfferAiPanel,
    OfferBugPanel,
    DisplayPanel,
    PropertiesDetails,
    LayerSearch,
    LayerMenuButton,
    LayerNewButton,
    CommitLayerRename,
    LayerRow,
    ActivatePane,
    OfferPointPick,
    CompletionItem,
    CompletionBox,
    ViewportTab,
    PaneTitle,
    PaneCornerButton,
    PaneTitleArrow,
    OfferGumballRelocate,
    OfferGumballBegin,
    SelectionIdle,
    SelectionCommand,
    // Chrome that also exists in ShellChrome.
    ViewCube,
    ViewGizmo,
}

/// Max stages any one pointer event plans.
pub const POINTER_PLAN_CAPACITY: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerPlan {
    stages: [PointerStage; POINTER_PLAN_CAPACITY],
    len: usize,
}

impl PointerPlan {
    fn new() -> PointerPlan {
        PointerPlan {
            stages: [PointerStage::PassThrough; POINTER_PLAN_CAPACITY],
            len: 0,
        }
    }

    fn push(&mut self, stage: PointerStage) {
        if let Some(slot) = self.stages.get_mut(self.len) {
            *slot = stage;
            self.len += 1;
        }
    }

    pub fn stages(&self) -> &[PointerStage] {
        &self.stages[..self.len]
    }

    /// True for stages that consume or pass through unconditionally (the host stops there).
    pub fn is_terminal(stage: &PointerStage) -> bool {
        !matches!(
            stage,
            PointerStage::ClearLastTitleClick
                | PointerStage::ClearSidebarTooltip
                | PointerStage::UpdateConsoleFocus { .. }
                | PointerStage::UnfocusLayerSearch
                | PointerStage::OfferCommandBar
                | PointerStage::OfferAiPanel
                | PointerStage::OfferBugPanel
                | PointerStage::CommitLayerRename
                | PointerStage::ActivatePane
                | PointerStage::OfferPointPick
                | PointerStage::OfferGumballRelocate
                | PointerStage::OfferGumballBegin
        )
    }
}

/// Pure pointer-event routing plan (#365).
///
/// The host snapshots which chrome/viewport hit rects contain the pointer into `hits`
/// (using `PTR_*` bits), and Rust returns the exact ordered claim/pass-through sequence
/// ending at the first terminal stage.
pub fn pointer_plan(phase: PointerPhase, e: &Event, hits: u64) -> PointerPlan {
    let has = |bit: u64| hits & bit != 0;
    let mut p = PointerPlan::new();
    macro_rules! stage {
        ($s:expr) => {{
            let s = $s;
            p.push(s);
            if PointerPlan::is_terminal(&s) {
                return p;
            }
        }};
    }
    let press = e.is_press();
    let release = e.value == Value::Release;

    match phase {
        PointerPhase::TitleDoubleClick => {
            if e.key != Key::LeftMouse {
                stage!(PointerStage::PassThrough);
            }
            if release && has(PTR_TITLE_RELEASE_GUARD) {
                stage!(PointerStage::TitleReleaseGuard);
            }
            if !matches!(e.value, Value::Press | Value::DoubleClick) {
                stage!(PointerStage::PassThrough);
            }
            if !has(PTR_PANE_TITLE) || has(PTR_PANE_TITLE_ARROW) {
                stage!(PointerStage::ClearLastTitleClick);
                stage!(PointerStage::PassThrough);
            }
            if has(PTR_TITLE_DOUBLE_CLICK_MATCH) {
                stage!(PointerStage::TitleDoubleClick);
            }
            stage!(PointerStage::PassThrough);
        }
        PointerPhase::ToolScroll => {
            if has(PTR_TOOL_SCROLL_DRAG) {
                if e.key == Key::MouseMove && has(PTR_TOOL_SCROLL_INDICATOR) {
                    stage!(PointerStage::ToolScrollDragMove);
                }
                if (e.key == Key::LeftMouse && release) || e.key == Key::Esc {
                    stage!(PointerStage::ToolScrollDragEnd);
                }
            }
            if has(PTR_TOOL_SCROLL_INDICATOR)
                && e.key == Key::LeftMouse
                && press
                && has(PTR_TOOL_SCROLL_TRACK)
            {
                if has(PTR_TOOL_SCROLL_THUMB) {
                    stage!(PointerStage::ToolScrollThumbPress);
                } else {
                    stage!(PointerStage::ToolScrollTrackPage);
                }
            }
            stage!(PointerStage::PassThrough);
        }
        PointerPhase::ShellChrome => {
            if matches!(e.key, Key::WheelUp | Key::WheelDown) {
                if !press {
                    stage!(PointerStage::PassThrough);
                }
                let down = e.key == Key::WheelDown;
                let horizontal = e.shift();
                if has(PTR_CMDBAR_TAB_ROW) {
                    stage!(PointerStage::ScrollCategoryStrip { down, horizontal });
                }
                if has(PTR_TOOL_SCROLL_VIEWPORT) {
                    stage!(PointerStage::ScrollToolBand { down, horizontal });
                }
                if has(PTR_LAYER_SCROLL_VIEWPORT) {
                    stage!(PointerStage::ScrollLayerList { down, horizontal });
                }
                stage!(PointerStage::PassThrough);
            }
            if !press {
                stage!(PointerStage::PassThrough);
            }
            if matches!(e.key, Key::LeftMouse | Key::RightMouse) {
                stage!(PointerStage::ClearSidebarTooltip);
            }
            if e.key == Key::RightMouse {
                if has(PTR_SIDEBAR_FLYOUT_ACTION) {
                    stage!(PointerStage::ChromeRightFlyout);
                }
                if has(PTR_SIDEBAR_ACTION) {
                    stage!(PointerStage::ChromeRightSidebar);
                }
                stage!(PointerStage::PassThrough);
            }
            if e.key != Key::LeftMouse {
                stage!(PointerStage::PassThrough);
            }
            stage!(PointerStage::UpdateConsoleFocus {
                focused: has(PTR_CMDBAR_BODY),
            });
            if has(PTR_VIEW_CUBE) {
                stage!(PointerStage::ViewCube);
            }
            if has(PTR_VIEW_GIZMO) {
                stage!(PointerStage::ViewGizmo);
            }
            if has(PTR_VIEWPORT_TAB) {
                stage!(PointerStage::ChromeViewportTab);
            }
            if has(PTR_PANE_CORNER_BUTTON) {
                stage!(PointerStage::ChromePaneCorner);
            }
            if has(PTR_PANE_TITLE_ARROW) {
                stage!(PointerStage::ChromePaneTitleArrow);
            }
            if has(PTR_PANE_TITLE) {
                stage!(PointerStage::ChromePaneTitle);
            }
            stage!(PointerStage::PassThrough);
        }
        PointerPhase::ModalPointer => {
            // Armed menu opens on left release and never reaches another owner.
            if has(PTR_PENDING_MENU) && e.key == Key::LeftMouse && release {
                stage!(PointerStage::OpenPendingMenu);
            }
            // Tab-strip wheel cycles tabs; wheel elsewhere passes through to Blender zoom.
            if matches!(e.key, Key::WheelUp | Key::WheelDown) {
                if has(PTR_VIEWPORT_TAB) {
                    stage!(PointerStage::TabStripWheel {
                        down: e.key == Key::WheelDown,
                    });
                }
                stage!(PointerStage::ViewWheelPassThrough);
            }
            if !(e.key == Key::LeftMouse && press) {
                stage!(PointerStage::PassThrough);
            }
            // Left-press priority cascade.
            if has(PTR_LAYER_SEARCH_FOCUSED) && !has(PTR_LAYER_SEARCH) {
                stage!(PointerStage::UnfocusLayerSearch);
            }
            stage!(PointerStage::OfferCommandBar);
            // Dock / outside-viewport chrome is claimed BEFORE the VIEW_3D guard.
            if has(PTR_OSNAP_PANEL) {
                stage!(PointerStage::OsnapPanel);
            }
            if has(PTR_LEFT_HEADER) {
                stage!(PointerStage::LeftHeader);
            }
            if has(PTR_SIDEBAR_ACTION) {
                stage!(PointerStage::SidebarAction);
            }
            if has(PTR_RIGHT_TAB) {
                stage!(PointerStage::RightTab);
            }
            stage!(PointerStage::OfferAiPanel);
            stage!(PointerStage::OfferBugPanel);
            if has(PTR_DISPLAY_PANEL) {
                stage!(PointerStage::DisplayPanel);
            }
            if has(PTR_PROPERTIES_DETAILS) {
                stage!(PointerStage::PropertiesDetails);
            }
            if has(PTR_LAYER_SEARCH) {
                stage!(PointerStage::LayerSearch);
            }
            if has(PTR_LAYER_MENU_BUTTON) {
                stage!(PointerStage::LayerMenuButton);
            }
            if has(PTR_LAYER_NEW_BUTTON) {
                stage!(PointerStage::LayerNewButton);
            }
            if !has(PTR_LAYER_ROW) && has(PTR_LAYER_RENAME_EDITING) {
                stage!(PointerStage::CommitLayerRename);
            }
            if has(PTR_LAYER_ROW) {
                stage!(PointerStage::LayerRow);
            }
            // Not-in-a-viewport guard: status bar / non-viewport clicks pass through.
            if !has(PTR_IN_VIEW3D) {
                stage!(PointerStage::PassThrough);
            }
            stage!(PointerStage::ActivatePane);
            // The view cube is chrome: it navigates before a command can place a
            // point, but never over the floating autocomplete list.
            if has(PTR_HAS_REGION)
                && has(PTR_VIEW_CUBE)
                && !has(PTR_COMPLETION_ITEM)
                && !has(PTR_COMPLETION_BOX)
            {
                stage!(PointerStage::ViewCube);
            }
            // The axis orientation gizmo is a separate chrome claim with the same
            // priority: it navigates before a command can place a point, but never
            // over the floating autocomplete list.
            if has(PTR_HAS_REGION)
                && has(PTR_VIEW_GIZMO)
                && !has(PTR_COMPLETION_ITEM)
                && !has(PTR_COMPLETION_BOX)
            {
                stage!(PointerStage::ViewGizmo);
            }
            if has(PTR_ACTIVE_COMMAND) && has(PTR_WANTS_POINT) && has(PTR_HAS_REGION) {
                stage!(PointerStage::OfferPointPick);
            }
            // Floating autocomplete list wins over tab strip, pane title, Gumball and selection.
            if has(PTR_HAS_REGION) {
                if has(PTR_COMPLETION_ITEM) {
                    stage!(PointerStage::CompletionItem);
                }
                if has(PTR_COMPLETION_BOX) {
                    stage!(PointerStage::CompletionBox);
                }
            }
            // Tab strip wins over pane title, corner button, title arrow, Gumball and selection.
            if has(PTR_HAS_REGION) && has(PTR_VIEWPORT_TAB) {
                stage!(PointerStage::ViewportTab);
            }
            // Pane title wins over corner button, title arrow, Gumball and selection (idle only).
            if !has(PTR_ACTIVE_COMMAND) && has(PTR_HAS_REGION) && has(PTR_PANE_TITLE) {
                stage!(PointerStage::PaneTitle);
            }
            if has(PTR_HAS_REGION) && has(PTR_PANE_CORNER_BUTTON) {
                stage!(PointerStage::PaneCornerButton);
            }
            if !has(PTR_ACTIVE_COMMAND) && has(PTR_HAS_REGION) && has(PTR_PANE_TITLE_ARROW) {
                stage!(PointerStage::PaneTitleArrow);
            }
            if has(PTR_HAS_REGION)
                && has(PTR_HAS_SPACE)
                && (!has(PTR_ACTIVE_COMMAND) || has(PTR_GUMBALL_NUMERIC))
            {
                stage!(PointerStage::OfferGumballRelocate);
            }
            if !has(PTR_ACTIVE_COMMAND) {
                stage!(PointerStage::OfferGumballBegin);
            }
            if !has(PTR_ACTIVE_COMMAND) && has(PTR_HAS_REGION) {
                stage!(PointerStage::SelectionIdle);
            }
            if has(PTR_ACTIVE_COMMAND) && has(PTR_HAS_REGION) && has(PTR_AT_SELECTION_STEP) {
                stage!(PointerStage::SelectionCommand);
            }
            stage!(PointerStage::PassThrough);
        }
    }
    p
}
