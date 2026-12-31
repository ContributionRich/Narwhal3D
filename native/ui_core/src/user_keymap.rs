//! User keymap document: versioned JSON, platform modifiers, presets and conflicts.
//!
//! Rust owns the data model, strict parsing, platform modifier mapping, conflict
//! detection and the built-in preset contents. Python keeps only the host work:
//! `bpy` keymap enumeration and registration, the Settings > Keyboard widgets and
//! the ctypes marshaling; it passes the live command registry in as a catalog so
//! the same registry drives the command line and the keymap editor.
//!
//! Bindings are by **physical key position** ([`KeyCode::Letter`] is the position
//! that prints `A` on QWERTY, `Q` on AZERTY) and by **abstract modifiers**
//! ([`Modifiers::primary`] is Ctrl on Windows/Linux and Cmd on macOS). The document
//! is JSON, parsed by the serde_json dependency this crate already has.
//!
//! The command-line rule: unmodified printable keys always belong to the command
//! line, so a binding on a printable key requires at least one modifier
//! ([`KeyChord::validate_binding`]). Function, numpad and named special keys may
//! be bound bare.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Current keymap document schema version.
pub const KEYMAP_VERSION: u32 = 1;

/// Maximum bindings in one document.
pub const MAX_BINDINGS: usize = 4096;

/// Maximum bytes in a keymap or preset name.
pub const MAX_NAME_BYTES: usize = 128;

/// Maximum bytes in a command id.
pub const MAX_COMMAND_BYTES: usize = 256;

/// Maximum bytes in an optional argument string.
pub const MAX_ARGUMENT_BYTES: usize = 4096;

/// Host platform whose modifier conventions apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    /// Windows: `Primary` is Ctrl.
    Windows,
    /// macOS: `Primary` is Cmd, with the macOS glyph conventions.
    MacOs,
    /// Linux: `Primary` is Ctrl.
    Linux,
}

impl Platform {
    /// The platform this binary runs on (macOS only for development builds).
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    /// Stable lowercase id used in keymap files and tests.
    pub fn id(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::MacOs => "macos",
            Self::Linux => "linux",
        }
    }

    /// Parse a platform id (`windows`, `macos`, `linux`; `darwin`/`osx` accepted).
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "windows" | "win" | "win32" => Some(Self::Windows),
            "macos" | "mac" | "osx" | "darwin" => Some(Self::MacOs),
            "linux" => Some(Self::Linux),
            _ => None,
        }
    }
}

/// Abstract modifier flags stored in the document.
///
/// `primary` is the portable one: Ctrl on Windows/Linux, Cmd on macOS. `ctrl` is
/// the literal Control key on every platform (on macOS that is different from
/// `primary`). `meta` is Cmd on macOS and the Windows/Super key elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Modifiers {
    /// Ctrl on Windows/Linux, Cmd on macOS.
    pub primary: bool,
    /// The literal Control key.
    pub ctrl: bool,
    /// Alt (Option on macOS).
    pub alt: bool,
    /// Shift.
    pub shift: bool,
    /// Cmd on macOS, Windows/Super elsewhere.
    pub meta: bool,
}

impl Modifiers {
    /// True when no modifier is set.
    pub const fn is_empty(self) -> bool {
        !(self.primary || self.ctrl || self.alt || self.shift || self.meta)
    }

    /// Canonical modifier tokens, in round-trip order.
    pub fn tokens(self) -> Vec<&'static str> {
        let mut out = Vec::new();
        for (set, token) in [
            (self.primary, "Primary"),
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
            (self.meta, "Meta"),
        ] {
            if set {
                out.push(token);
            }
        }
        out
    }
}

/// Named non-printing keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NamedKey {
    /// Escape.
    Escape,
    /// Enter/Return.
    Enter,
    /// Tab.
    Tab,
    /// Space bar (printable, but named for a stable physical code).
    Space,
    /// Backspace.
    Backspace,
    /// Delete/forward delete.
    Delete,
    /// Insert.
    Insert,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Up arrow.
    ArrowUp,
    /// Down arrow.
    ArrowDown,
    /// Left arrow.
    ArrowLeft,
    /// Right arrow.
    ArrowRight,
}

impl NamedKey {
    fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "escape" | "esc" => Some(Self::Escape),
            "enter" | "return" | "ret" => Some(Self::Enter),
            "tab" => Some(Self::Tab),
            "space" | "spacebar" => Some(Self::Space),
            "backspace" | "back_space" => Some(Self::Backspace),
            "delete" | "del" => Some(Self::Delete),
            "insert" | "ins" => Some(Self::Insert),
            "home" => Some(Self::Home),
            "end" => Some(Self::End),
            "pageup" | "page_up" | "pgup" => Some(Self::PageUp),
            "pagedown" | "page_down" | "pgdn" => Some(Self::PageDown),
            "arrowup" | "up" => Some(Self::ArrowUp),
            "arrowdown" | "down" => Some(Self::ArrowDown),
            "arrowleft" | "left" => Some(Self::ArrowLeft),
            "arrowright" | "right" => Some(Self::ArrowRight),
            _ => None,
        }
    }

    /// Canonical key code.
    pub fn id(self) -> &'static str {
        match self {
            Self::Escape => "Escape",
            Self::Enter => "Enter",
            Self::Tab => "Tab",
            Self::Space => "Space",
            Self::Backspace => "Backspace",
            Self::Delete => "Delete",
            Self::Insert => "Insert",
            Self::Home => "Home",
            Self::End => "End",
            Self::PageUp => "PageUp",
            Self::PageDown => "PageDown",
            Self::ArrowUp => "ArrowUp",
            Self::ArrowDown => "ArrowDown",
            Self::ArrowLeft => "ArrowLeft",
            Self::ArrowRight => "ArrowRight",
        }
    }

    fn display(self) -> &'static str {
        match self {
            Self::Escape => "Esc",
            Self::Enter => "Enter",
            Self::Tab => "Tab",
            Self::Space => "Space",
            Self::Backspace => "Bksp",
            Self::Delete => "Del",
            Self::Insert => "Ins",
            Self::Home => "Home",
            Self::End => "End",
            Self::PageUp => "PgUp",
            Self::PageDown => "PgDn",
            Self::ArrowUp => "↑",
            Self::ArrowDown => "↓",
            Self::ArrowLeft => "←",
            Self::ArrowRight => "→",
        }
    }

    fn host_event(self) -> &'static str {
        match self {
            Self::Escape => "ESC",
            Self::Enter => "RET",
            Self::Tab => "TAB",
            Self::Space => "SPACE",
            Self::Backspace => "BACK_SPACE",
            Self::Delete => "DEL",
            Self::Insert => "INSERT",
            Self::Home => "HOME",
            Self::End => "END",
            Self::PageUp => "PAGE_UP",
            Self::PageDown => "PAGE_DOWN",
            Self::ArrowUp => "UP_ARROW",
            Self::ArrowDown => "DOWN_ARROW",
            Self::ArrowLeft => "LEFT_ARROW",
            Self::ArrowRight => "RIGHT_ARROW",
        }
    }
}

/// Punctuation keys, addressed by physical position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Punctuation {
    /// `-`.
    Minus,
    /// `=`.
    Equal,
    /// `[`.
    BracketLeft,
    /// `]`.
    BracketRight,
    /// `\`.
    Backslash,
    /// `;`.
    Semicolon,
    /// `'`.
    Quote,
    /// `` ` ``.
    Backquote,
    /// `,`.
    Comma,
    /// `.`.
    Period,
    /// `/`.
    Slash,
}

impl Punctuation {
    fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "-" | "minus" => Some(Self::Minus),
            "=" | "equal" => Some(Self::Equal),
            "[" | "bracketleft" => Some(Self::BracketLeft),
            "]" | "bracketright" => Some(Self::BracketRight),
            "\\" | "backslash" => Some(Self::Backslash),
            ";" | "semicolon" => Some(Self::Semicolon),
            "'" | "quote" => Some(Self::Quote),
            "`" | "backquote" => Some(Self::Backquote),
            "," | "comma" => Some(Self::Comma),
            "." | "period" => Some(Self::Period),
            "/" | "slash" => Some(Self::Slash),
            _ => None,
        }
    }

    /// Canonical key code.
    pub fn id(self) -> &'static str {
        match self {
            Self::Minus => "Minus",
            Self::Equal => "Equal",
            Self::BracketLeft => "BracketLeft",
            Self::BracketRight => "BracketRight",
            Self::Backslash => "Backslash",
            Self::Semicolon => "Semicolon",
            Self::Quote => "Quote",
            Self::Backquote => "Backquote",
            Self::Comma => "Comma",
            Self::Period => "Period",
            Self::Slash => "Slash",
        }
    }

    fn display(self) -> &'static str {
        match self {
            Self::Minus => "-",
            Self::Equal => "=",
            Self::BracketLeft => "[",
            Self::BracketRight => "]",
            Self::Backslash => "\\",
            Self::Semicolon => ";",
            Self::Quote => "'",
            Self::Backquote => "`",
            Self::Comma => ",",
            Self::Period => ".",
            Self::Slash => "/",
        }
    }

    fn host_event(self) -> &'static str {
        match self {
            Self::Minus => "MINUS",
            Self::Equal => "EQUAL",
            Self::BracketLeft => "LEFT_BRACKET",
            Self::BracketRight => "RIGHT_BRACKET",
            Self::Backslash => "BACK_SLASH",
            Self::Semicolon => "SEMI_COLON",
            Self::Quote => "QUOTE",
            Self::Backquote => "ACCENT_GRAVE",
            Self::Comma => "COMMA",
            Self::Period => "PERIOD",
            Self::Slash => "SLASH",
        }
    }
}

/// One physical key, independent of the keyboard layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyCode {
    /// Letter position, `b'A'..=b'Z'`.
    Letter(u8),
    /// Digit position, `0..=9`.
    Digit(u8),
    /// Function key, `1..=24`.
    Function(u8),
    /// Numpad digit, `0..=9`.
    Numpad(u8),
    /// Punctuation position.
    Punctuation(Punctuation),
    /// Named special key.
    Named(NamedKey),
}

impl KeyCode {
    /// A letter position from an ASCII letter of either case.
    pub fn letter(c: char) -> Option<Self> {
        c.is_ascii_alphabetic()
            .then(|| Self::Letter(c.to_ascii_uppercase() as u8))
    }

    /// Parse a key code: `KeyA`/`A`, `Digit1`/`1`, `F5`, `Numpad7`,
    /// punctuation names or symbols, and named special keys.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(rest) = text.strip_prefix("Key") {
            if rest.len() == 1 {
                return Self::letter(rest.chars().next()?);
            }
        }
        if let Some(rest) = text.strip_prefix("Digit") {
            if let Some(digit) = rest.parse::<u8>().ok().filter(|d| *d <= 9) {
                return Some(Self::Digit(digit));
            }
        }
        if let Some(rest) = text.strip_prefix('F') {
            if let Ok(number) = rest.parse::<u8>() {
                if (1..=24).contains(&number) {
                    return Some(Self::Function(number));
                }
            }
        }
        if let Some(rest) = text.strip_prefix("Numpad") {
            if let Ok(digit) = rest.parse::<u8>() {
                if digit <= 9 {
                    return Some(Self::Numpad(digit));
                }
            }
        }
        if let Some(named) = NamedKey::parse(text) {
            return Some(Self::Named(named));
        }
        if let Some(punctuation) = Punctuation::parse(text) {
            return Some(Self::Punctuation(punctuation));
        }
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_ascii_alphabetic() => Self::letter(c),
            (Some(c), None) if c.is_ascii_digit() => c.to_digit(10).map(|d| Self::Digit(d as u8)),
            _ => None,
        }
    }

    /// Canonical key code, round-tripped by [`Self::parse`].
    pub fn id(self) -> String {
        match self {
            Self::Letter(c) => format!("Key{}", c as char),
            Self::Digit(d) => format!("Digit{d}"),
            Self::Function(n) => format!("F{n}"),
            Self::Numpad(n) => format!("Numpad{n}"),
            Self::Punctuation(p) => p.id().to_string(),
            Self::Named(n) => n.id().to_string(),
        }
    }

    /// True when the key produces printable text and therefore needs a modifier.
    pub fn is_printable(self) -> bool {
        matches!(
            self,
            Self::Letter(_) | Self::Digit(_) | Self::Punctuation(_) | Self::Named(NamedKey::Space)
        )
    }

    /// The host's event-type name for this physical key.
    ///
    /// Letters and digits are their character, function keys `F1`, numpad keys
    /// `NUMPAD_1`, and named keys the host's own names (`RET`, `ESC`, `DEL`,
    /// `PAGE_UP`, `UP_ARROW`, ...). Punctuation uses the host event names
    /// (`LEFT_BRACKET`, `SEMI_COLON`, ...) and needs the host test that will
    /// register a punctuation binding.
    pub fn host_event(self) -> String {
        match self {
            Self::Letter(c) => (c as char).to_string(),
            Self::Digit(d) => d.to_string(),
            Self::Function(n) => format!("F{n}"),
            Self::Numpad(n) => format!("NUMPAD_{n}"),
            Self::Punctuation(p) => p.host_event().to_string(),
            Self::Named(n) => n.host_event().to_string(),
        }
    }

    fn display(self) -> String {
        match self {
            Self::Letter(c) => (c as char).to_string(),
            Self::Digit(d) => d.to_string(),
            Self::Function(n) => format!("F{n}"),
            Self::Numpad(n) => format!("Num{n}"),
            Self::Punctuation(p) => p.display().to_string(),
            Self::Named(n) => n.display().to_string(),
        }
    }
}

/// A modifier set plus one physical key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyChord {
    /// Abstract modifiers.
    pub modifiers: Modifiers,
    /// Physical key.
    pub key: KeyCode,
}

impl KeyChord {
    /// Build a chord.
    pub fn new(modifiers: Modifiers, key: KeyCode) -> Self {
        Self { modifiers, key }
    }

    /// Parse `[Modifier+]*Key`, e.g. `Shift+D`, `Primary+Alt+Z`, `F11`.
    ///
    /// Modifier names are case-insensitive: `Primary`, `Ctrl`/`Control`,
    /// `Alt`/`Option`, `Shift`, `Meta`/`Super`/`Cmd`/`Command`/`Win`. A modifier
    /// named twice is refused rather than silently merged.
    pub fn parse(text: &str) -> Result<Self, KeymapError> {
        let input = text.trim();
        if input.is_empty() {
            return Err(KeymapError::InvalidChord {
                text: text.to_string(),
                reason: "the chord is empty".to_string(),
            });
        }
        let mut modifiers = Modifiers::default();
        let parts: Vec<&str> = input.split('+').map(str::trim).collect();
        let (last, prefix) = parts
            .split_last()
            .ok_or_else(|| KeymapError::InvalidChord {
                text: text.to_string(),
                reason: "the chord is empty".to_string(),
            })?;
        for part in prefix {
            let flags = match part.to_ascii_lowercase().as_str() {
                "primary" | "cmdorctrl" | "commandorcontrol" => &mut modifiers.primary,
                "ctrl" | "control" => &mut modifiers.ctrl,
                "alt" | "option" | "opt" => &mut modifiers.alt,
                "shift" => &mut modifiers.shift,
                "meta" | "super" | "cmd" | "command" | "win" | "windows" => &mut modifiers.meta,
                _ => {
                    return Err(KeymapError::InvalidChord {
                        text: text.to_string(),
                        reason: format!("unknown modifier `{part}`"),
                    });
                }
            };
            if *flags {
                return Err(KeymapError::InvalidChord {
                    text: text.to_string(),
                    reason: format!("modifier `{part}` is repeated"),
                });
            }
            *flags = true;
        }
        match KeyCode::parse(last) {
            Some(key) => Ok(Self { modifiers, key }),
            None => Err(KeymapError::InvalidChord {
                text: text.to_string(),
                reason: format!("unknown key `{last}`"),
            }),
        }
    }

    /// Canonical text, round-tripped by [`Self::parse`].
    pub fn text(self) -> String {
        let mut out = String::new();
        for token in self.modifiers.tokens() {
            out.push_str(token);
            out.push('+');
        }
        out.push_str(&self.key.id());
        out
    }

    /// Enforce the command-line rule: a printable key needs a modifier.
    pub fn validate_binding(self) -> Result<(), KeymapError> {
        if self.key.is_printable() && self.modifiers.is_empty() {
            return Err(KeymapError::BarePrintableKey { chord: self.text() });
        }
        Ok(())
    }

    /// The chord that resolves to `pressed` on `platform`: what a recorder saves. Ctrl
    /// (Cmd on macOS) becomes `Primary`, so the shortcut also works on the other platforms.
    pub fn from_pressed(pressed: ResolvedChord, platform: Platform) -> Self {
        let mac = platform == Platform::MacOs;
        Self {
            modifiers: Modifiers {
                primary: if mac { pressed.meta } else { pressed.ctrl },
                ctrl: mac && pressed.ctrl,
                alt: pressed.alt,
                shift: pressed.shift,
                meta: !mac && pressed.meta,
            },
            key: pressed.key,
        }
    }

    /// Resolve abstract modifiers to the physical ones on `platform`.
    pub fn resolve(self, platform: Platform) -> ResolvedChord {
        let m = self.modifiers;
        match platform {
            Platform::MacOs => ResolvedChord {
                ctrl: m.ctrl,
                alt: m.alt,
                shift: m.shift,
                meta: m.meta || m.primary,
                key: self.key,
            },
            Platform::Windows | Platform::Linux => ResolvedChord {
                ctrl: m.ctrl || m.primary,
                alt: m.alt,
                shift: m.shift,
                meta: m.meta,
                key: self.key,
            },
        }
    }

    /// Platform-specific human-readable chord.
    pub fn display(self, platform: Platform) -> String {
        self.resolve(platform).display(platform)
    }
}

/// A chord with abstract modifiers resolved for one platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResolvedChord {
    /// Control.
    pub ctrl: bool,
    /// Alt/Option.
    pub alt: bool,
    /// Shift.
    pub shift: bool,
    /// Cmd on macOS, Windows/Super elsewhere.
    pub meta: bool,
    /// Physical key.
    pub key: KeyCode,
}

impl ResolvedChord {
    /// Blender-style modifier bits, using the `keymap_policy` `MOD_*` flags.
    pub fn host_mod_bits(self) -> u32 {
        let mut bits = 0;
        if self.ctrl {
            bits |= crate::keymap_policy::MOD_CTRL;
        }
        if self.alt {
            bits |= crate::keymap_policy::MOD_ALT;
        }
        if self.shift {
            bits |= crate::keymap_policy::MOD_SHIFT;
        }
        if self.meta {
            bits |= crate::keymap_policy::MOD_OSKEY;
        }
        bits
    }

    /// Platform-specific human-readable chord: macOS glyphs in the HIG order
    /// (`⌃⌥⇧⌘`), otherwise `Ctrl+Alt+Shift+Meta+`.
    pub fn display(self, platform: Platform) -> String {
        let key = self.key.display();
        if platform == Platform::MacOs {
            let mut out = String::new();
            if self.ctrl {
                out.push('⌃');
            }
            if self.alt {
                out.push('⌥');
            }
            if self.shift {
                out.push('⇧');
            }
            if self.meta {
                out.push('⌘');
            }
            out.push_str(&key);
            out
        } else {
            let mut parts = Vec::new();
            if self.ctrl {
                parts.push("Ctrl".to_string());
            }
            if self.alt {
                parts.push("Alt".to_string());
            }
            if self.shift {
                parts.push("Shift".to_string());
            }
            if self.meta {
                parts.push("Meta".to_string());
            }
            parts.push(key);
            parts.join("+")
        }
    }
}

/// Scope in which a binding is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Context {
    /// Always active.
    Global,
    /// Active while the viewport has focus and no command is running.
    Viewport,
    /// Active while a command is collecting input.
    ActiveCommand,
}

impl Context {
    /// Stable lowercase id used in the document.
    pub fn id(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Viewport => "viewport",
            Self::ActiveCommand => "active-command",
        }
    }

    /// Parse a context id.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "global" => Some(Self::Global),
            "viewport" => Some(Self::Viewport),
            "active-command" | "active_command" | "command" => Some(Self::ActiveCommand),
            _ => None,
        }
    }

    /// Resolution order: a higher value wins when chords overlap.
    pub fn precedence(self) -> u8 {
        match self {
            Self::Global => 0,
            Self::Viewport => 1,
            Self::ActiveCommand => 2,
        }
    }
}

/// One chord-to-command assignment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    /// Scope.
    pub context: Context,
    /// Chord.
    pub chord: KeyChord,
    /// Command id from the registry.
    pub command: String,
    /// Optional command-line arguments sent with the command.
    pub arguments: Option<String>,
}

impl Binding {
    /// Build a binding.
    pub fn new(context: Context, chord: KeyChord, command: impl Into<String>) -> Self {
        Self {
            context,
            chord,
            command: command.into(),
            arguments: None,
        }
    }

    /// Attach command-line arguments.
    pub fn with_arguments(mut self, arguments: impl Into<String>) -> Self {
        self.arguments = Some(arguments.into());
        self
    }

    /// What runs: the command with its arguments, as typed on the command line.
    pub fn line(&self) -> String {
        match self.arguments.as_deref().map(str::trim) {
            Some(a) if !a.is_empty() => format!("{} {a}", self.command),
            _ => self.command.clone(),
        }
    }

    /// The first document-validation error, for the single-error mutation API.
    fn validate_one(&self) -> Result<(), KeymapError> {
        self.validate(&[]).into_iter().next().map_or(Ok(()), Err)
    }

    fn validate(&self, catalog: &[&str]) -> Vec<KeymapError> {
        let mut errors = Vec::new();
        if let Err(error) = self.chord.validate_binding() {
            errors.push(error);
        }
        let command = self.command.trim();
        if command.is_empty() {
            errors.push(KeymapError::EmptyCommand);
        } else if command.len() > MAX_COMMAND_BYTES {
            errors.push(KeymapError::TextTooLong { field: "command" });
        } else if command.chars().any(char::is_control) {
            errors.push(KeymapError::InvalidCommandText {
                command: command.to_string(),
            });
        } else if !catalog.is_empty()
            && !catalog
                .iter()
                .any(|known| known.eq_ignore_ascii_case(command))
        {
            errors.push(KeymapError::UnknownCommand {
                command: command.to_string(),
            });
        }
        if let Some(arguments) = &self.arguments {
            if arguments.len() > MAX_ARGUMENT_BYTES {
                errors.push(KeymapError::TextTooLong { field: "arguments" });
            }
            if arguments.chars().any(|c| c.is_control() && c != '\t') {
                errors.push(KeymapError::InvalidCommandText {
                    command: format!("arguments for {}", self.command),
                });
            }
        }
        errors
    }
}

/// One shortcut resolved for the host, ready to become a keymap item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostShortcut {
    /// Scope the host registers it in.
    pub context: Context,
    /// Chord with abstract modifiers resolved for the target platform.
    pub chord: ResolvedChord,
    /// Command id from the registry.
    pub command: String,
    /// Optional command-line arguments.
    pub arguments: Option<String>,
    /// Why the operating system reserves this chord, if it does. The host
    /// decides whether to skip it, warn, or register it anyway.
    pub os_reserved: Option<&'static str>,
}

/// Built-in keymap preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Preset {
    /// Narwhal's current shortcut set.
    NarwhalDefault,
    /// Reference-CAD-style function keys and Ctrl chords.
    Classic,
    /// Blender-friendly chords, adapted where the command line owns a key.
    BlenderLike,
}

impl Preset {
    /// Every preset, in UI order.
    pub const ALL: [Preset; 3] = [Preset::NarwhalDefault, Preset::Classic, Preset::BlenderLike];

    /// Stable lowercase id used in the document.
    pub fn id(self) -> &'static str {
        match self {
            Self::NarwhalDefault => "narwhal-default",
            Self::Classic => "classic",
            Self::BlenderLike => "blender-like",
        }
    }

    /// User-facing name.
    pub fn name(self) -> &'static str {
        match self {
            Self::NarwhalDefault => "Narwhal Default",
            Self::Classic => "Classic CAD",
            Self::BlenderLike => "Blender-friendly",
        }
    }

    /// Parse a preset id.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.id().eq_ignore_ascii_case(text.trim()))
    }

    fn entries(self) -> &'static [(&'static str, &'static str, &'static str)] {
        // (context, chord, command). Chords are verified against the official
        // Blender keymap documentation for the Blender-like preset; see
        // docs/KEYBOARD_CUSTOMIZATION.md for the mapping table and deviations.
        match self {
            Self::NarwhalDefault => &[
                ("global", "Primary+S", "Save"),
                ("global", "Primary+O", "Open"),
                ("global", "Primary+N", "New"),
                ("global", "Primary+Q", "Exit"),
                ("global", "Primary+P", "Print"),
                ("global", "Primary+Z", "Undo"),
                ("global", "Primary+Y", "Redo"),
                ("global", "Primary+Shift+Z", "Redo"),
                ("global", "Primary+C", "CopyToClipboard"),
                ("global", "Primary+V", "Paste"),
                ("global", "Primary+X", "Cut"),
                ("global", "Primary+J", "Join"),
                ("global", "Primary+Alt+W", "SetDisplayMode Wireframe"),
                ("global", "Primary+Alt+S", "SetDisplayMode Shaded"),
                ("global", "Primary+Alt+R", "SetDisplayMode Rendered"),
                ("global", "Primary+Alt+G", "SetDisplayMode Ghosted"),
                ("global", "Primary+Alt+X", "SetDisplayMode XRay"),
                ("global", "F1", "Help"),
                ("global", "F8", "Ortho"),
                ("global", "F9", "Snap"),
                ("global", "F10", "PointsOn"),
                ("global", "F11", "PointsOff"),
                ("global", "Delete", "Delete"),
                // MEASURED (help commands/delete.htm): "Delete or Backspace".
                ("global", "Backspace", "Delete"),
                ("viewport", "Primary+A", "SelAll"),
                ("viewport", "Home", "UndoView"),
                ("viewport", "End", "RedoView"),
            ],
            Self::Classic => &[
                ("global", "Primary+S", "Save"),
                ("global", "Primary+O", "Open"),
                ("global", "Primary+N", "New"),
                ("global", "Primary+P", "Print"),
                ("global", "Primary+Z", "Undo"),
                ("global", "Primary+Y", "Redo"),
                ("global", "Primary+C", "CopyToClipboard"),
                ("global", "Primary+V", "Paste"),
                ("global", "Primary+X", "Cut"),
                ("global", "F1", "Help"),
                ("global", "F7", "Grid"),
                ("global", "F8", "Ortho"),
                ("global", "F9", "Snap"),
                ("global", "F10", "PointsOn"),
                ("global", "F11", "PointsOff"),
                ("global", "Delete", "Delete"),
                ("global", "Backspace", "Delete"),
            ],
            Self::BlenderLike => &[
                // Verified against the official Blender keymap documentation;
                // deviations forced by the command line are marked in the doc.
                ("global", "Primary+Z", "Undo"),
                ("global", "Primary+Shift+Z", "Redo"),
                ("global", "Primary+S", "Save"),
                ("global", "Primary+O", "Open"),
                ("global", "Primary+N", "New"),
                ("global", "Primary+Q", "Exit"),
                ("global", "F1", "Help"),
                ("viewport", "Alt+G", "Move"),
                ("viewport", "Alt+R", "Rotate"),
                ("viewport", "Alt+S", "Scale"),
                ("viewport", "Shift+D", "Copy"),
                ("viewport", "Primary+J", "Join"),
                ("viewport", "Primary+Alt+M", "Mirror"),
                ("viewport", "Shift+H", "Hide"),
                ("viewport", "Alt+H", "Show"),
                ("viewport", "Alt+E", "ExtrudeCrv"),
                ("viewport", "Primary+A", "SelAll"),
                ("viewport", "Numpad7", "Plan"),
                ("viewport", "Delete", "Delete"),
            ],
        }
    }

    /// Build the preset's keymap document.
    pub fn document(self) -> Result<KeymapDocument, KeymapError> {
        let mut bindings = Vec::new();
        for &(context, chord, command) in self.entries() {
            let context = Context::parse(context).ok_or_else(|| KeymapError::InvalidContext {
                text: context.to_string(),
            })?;
            let (command, arguments) = match command.split_once(' ') {
                Some((command, arguments)) => (command, Some(arguments)),
                None => (command, None),
            };
            let binding = Binding::new(context, KeyChord::parse(chord)?, command);
            bindings.push(match arguments {
                Some(a) => binding.with_arguments(a),
                None => binding,
            });
        }
        Ok(KeymapDocument {
            version: KEYMAP_VERSION,
            name: self.name().to_string(),
            base: Some(self),
            bindings,
        })
    }
}

/// One chord used by more than one binding in the same context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// Scope both bindings share.
    pub context: Context,
    /// Resolved chord on the queried platform.
    pub chord: ResolvedChord,
    /// Indices into [`KeymapDocument::bindings`], ascending.
    pub bindings: Vec<usize>,
}

/// A versioned keymap document, saved as JSON in the user config directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeymapDocument {
    /// Schema version, currently [`KEYMAP_VERSION`].
    pub version: u32,
    /// User-visible keymap name.
    pub name: String,
    /// Preset the document started from, or `None` once it is custom.
    pub base: Option<Preset>,
    /// Assignments in the user's order.
    pub bindings: Vec<Binding>,
}

impl KeymapDocument {
    /// Start a document from a preset.
    pub fn from_preset(preset: Preset) -> Result<Self, KeymapError> {
        preset.document()
    }

    /// Parse a keymap file strictly: unknown fields, wrong types, an unsupported
    /// version and malformed chords are named errors, never silently ignored.
    pub fn from_json(text: &str) -> Result<Self, KeymapError> {
        let value: Value =
            serde_json::from_str(text).map_err(|error| KeymapError::InvalidJson {
                detail: error.to_string(),
            })?;
        let object = value.as_object().ok_or(KeymapError::NotAnObject)?;
        for field in object.keys() {
            match field.as_str() {
                "version" | "name" | "base" | "bindings" => {}
                other => {
                    return Err(KeymapError::UnknownField {
                        field: other.to_string(),
                    });
                }
            }
        }
        for required in ["version", "name", "bindings"] {
            if !object.contains_key(required) {
                return Err(KeymapError::MissingField { field: required });
            }
        }
        let version =
            object
                .get("version")
                .and_then(Value::as_u64)
                .ok_or(KeymapError::WrongType {
                    field: "version",
                    expected: "an integer",
                })?;
        if version != u64::from(KEYMAP_VERSION) {
            return Err(KeymapError::UnsupportedVersion { found: version });
        }
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .ok_or(KeymapError::WrongType {
                field: "name",
                expected: "a string",
            })?
            .to_string();
        let base = match object.get("base") {
            None | Some(Value::Null) => None,
            Some(Value::String(id)) => Some(
                Preset::parse(id).ok_or_else(|| KeymapError::InvalidPreset { text: id.clone() })?,
            ),
            Some(_) => {
                return Err(KeymapError::WrongType {
                    field: "base",
                    expected: "a preset id or null",
                });
            }
        };
        let entries =
            object
                .get("bindings")
                .and_then(Value::as_array)
                .ok_or(KeymapError::WrongType {
                    field: "bindings",
                    expected: "an array",
                })?;
        if entries.len() > MAX_BINDINGS {
            return Err(KeymapError::TooManyBindings);
        }
        let mut bindings = Vec::with_capacity(entries.len());
        for entry in entries {
            bindings.push(parse_binding(entry)?);
        }
        let document = Self {
            version: KEYMAP_VERSION,
            name,
            base,
            bindings,
        };
        let errors = document.validate(&[]);
        if let Some(first) = errors.into_iter().next() {
            return Err(first);
        }
        Ok(document)
    }

    /// Canonical JSON for saving or sharing.
    pub fn to_json(&self) -> Result<String, KeymapError> {
        let bindings: Vec<Value> = self
            .bindings
            .iter()
            .map(|binding| {
                json!({
                    "context": binding.context.id(),
                    "chord": binding.chord.text(),
                    "command": binding.command,
                    "arguments": binding.arguments,
                })
            })
            .collect();
        let value = json!({
            "version": self.version,
            "name": self.name,
            "base": self.base.map(Preset::id),
            "bindings": bindings,
        });
        serde_json::to_string_pretty(&value).map_err(|error| KeymapError::Serialize {
            detail: error.to_string(),
        })
    }

    /// Every validation error, so the Settings UI can show them all at once.
    pub fn validate(&self, catalog: &[&str]) -> Vec<KeymapError> {
        let mut errors = Vec::new();
        if self.version != KEYMAP_VERSION {
            errors.push(KeymapError::UnsupportedVersion {
                found: u64::from(self.version),
            });
        }
        if self.name.trim().is_empty() {
            errors.push(KeymapError::TextTooLong { field: "name" });
        }
        if self.name.len() > MAX_NAME_BYTES {
            errors.push(KeymapError::TextTooLong { field: "name" });
        }
        if self.bindings.len() > MAX_BINDINGS {
            errors.push(KeymapError::TooManyBindings);
        }
        for binding in &self.bindings {
            errors.extend(binding.validate(catalog));
        }
        errors
    }

    /// Bindings sharing a context and resolved chord on `platform`.
    pub fn conflicts(&self, platform: Platform) -> Vec<Conflict> {
        let mut groups: BTreeMap<(Context, ResolvedChord), Vec<usize>> = BTreeMap::new();
        for (index, binding) in self.bindings.iter().enumerate() {
            groups
                .entry((binding.context, binding.chord.resolve(platform)))
                .or_default()
                .push(index);
        }
        groups
            .into_iter()
            .filter(|(_, indices)| indices.len() > 1)
            .map(|((context, chord), bindings)| Conflict {
                context,
                chord,
                bindings,
            })
            .collect()
    }

    /// Indices already using `context` + `chord` on `platform`.
    pub fn conflicts_for(
        &self,
        platform: Platform,
        context: Context,
        chord: KeyChord,
    ) -> Vec<usize> {
        let resolved = chord.resolve(platform);
        self.bindings
            .iter()
            .enumerate()
            .filter(|(_, binding)| {
                binding.context == context && binding.chord.resolve(platform) == resolved
            })
            .map(|(index, _)| index)
            .collect()
    }

    /// Every binding resolved for `platform` as host keymap items, sorted by
    /// context precedence, chord, then command.
    ///
    /// Refuses a printable key without a modifier anywhere in the document, so
    /// nothing can reach the host registration that would steal command-line
    /// typing. A chord the operating system reserves is still returned, with
    /// [`HostShortcut::os_reserved`] naming the reason, so the host can skip or
    /// warn instead of silently losing the key.
    pub fn to_host_shortcuts(&self, platform: Platform) -> Result<Vec<HostShortcut>, KeymapError> {
        let mut out = Vec::with_capacity(self.bindings.len());
        for binding in &self.bindings {
            binding.chord.validate_binding()?;
            out.push(HostShortcut {
                context: binding.context,
                chord: binding.chord.resolve(platform),
                command: binding.command.clone(),
                arguments: binding.arguments.clone(),
                os_reserved: os_reserved(binding.chord, platform),
            });
        }
        out.sort_by(|a, b| {
            (a.context.precedence(), a.chord, a.command.as_str()).cmp(&(
                b.context.precedence(),
                b.chord,
                b.command.as_str(),
            ))
        });
        Ok(out)
    }

    /// Add a binding after validating it like a loaded document.
    ///
    /// The chord, command and argument rules are the same ones
    /// [`Self::validate`] enforces on load, so a document built through this
    /// API always survives `to_json` followed by `from_json`.
    pub fn add(&mut self, binding: Binding) -> Result<(), KeymapError> {
        binding.validate_one()?;
        self.bindings.push(binding);
        Ok(())
    }

    /// Remove and return the binding at `index`.
    pub fn remove(&mut self, index: usize) -> Option<Binding> {
        if index < self.bindings.len() {
            Some(self.bindings.remove(index))
        } else {
            None
        }
    }

    /// Replace one binding's chord, validating the result like a loaded
    /// document.
    ///
    /// A chord that conflicts with another binding is still accepted: the
    /// caller decides whether to reassign or cancel.
    pub fn reassign(&mut self, index: usize, chord: KeyChord) -> Result<(), KeymapError> {
        let binding = self
            .bindings
            .get(index)
            .ok_or(KeymapError::BindingIndex { index })?;
        let mut updated = binding.clone();
        updated.chord = chord;
        updated.validate_one()?;
        self.bindings[index].chord = chord;
        Ok(())
    }

    /// Commands from `catalog` with no binding in any context, sorted.
    pub fn unassigned(&self, catalog: &[&str]) -> Vec<String> {
        let bound: BTreeSet<String> = self
            .bindings
            .iter()
            .map(|binding| binding.command.to_ascii_lowercase())
            .collect();
        let mut out: Vec<String> = catalog
            .iter()
            .filter(|command| !bound.contains(&command.to_ascii_lowercase()))
            .map(|command| (*command).to_string())
            .collect();
        out.sort_by_key(|command| command.to_ascii_lowercase());
        out
    }

    /// Commands that participate in a conflict on `platform`, each with the
    /// number of conflicting bindings, sorted by command.
    pub fn conflicting_commands(&self, platform: Platform) -> Vec<(String, usize)> {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for conflict in self.conflicts(platform) {
            for index in conflict.bindings {
                if let Some(binding) = self.bindings.get(index) {
                    *counts.entry(binding.command.clone()).or_default() += 1;
                }
            }
        }
        counts.into_iter().collect()
    }
}

fn parse_binding(value: &Value) -> Result<Binding, KeymapError> {
    let object = value.as_object().ok_or(KeymapError::WrongType {
        field: "bindings[]",
        expected: "an object",
    })?;
    for field in object.keys() {
        match field.as_str() {
            "context" | "chord" | "command" | "arguments" => {}
            other => {
                return Err(KeymapError::UnknownField {
                    field: other.to_string(),
                });
            }
        }
    }
    let context_text =
        object
            .get("context")
            .and_then(Value::as_str)
            .ok_or(KeymapError::WrongType {
                field: "context",
                expected: "a string",
            })?;
    let context = Context::parse(context_text).ok_or_else(|| KeymapError::InvalidContext {
        text: context_text.to_string(),
    })?;
    let chord_text = object
        .get("chord")
        .and_then(Value::as_str)
        .ok_or(KeymapError::WrongType {
            field: "chord",
            expected: "a string",
        })?;
    let chord = KeyChord::parse(chord_text)?;
    let command = object
        .get("command")
        .and_then(Value::as_str)
        .ok_or(KeymapError::WrongType {
            field: "command",
            expected: "a string",
        })?
        .to_string();
    let arguments = match object.get("arguments") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => {
            return Err(KeymapError::WrongType {
                field: "arguments",
                expected: "a string or null",
            });
        }
    };
    Ok(Binding {
        context,
        chord,
        command,
        arguments,
    })
}

/// Reason a keymap or chord was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeymapError {
    /// The text was not JSON.
    InvalidJson {
        /// Parser detail.
        detail: String,
    },
    /// The top-level JSON value was not an object.
    NotAnObject,
    /// A required field is absent.
    MissingField {
        /// Field name.
        field: &'static str,
    },
    /// A field has the wrong JSON type.
    WrongType {
        /// Field name.
        field: &'static str,
        /// What the field should be.
        expected: &'static str,
    },
    /// A field the schema does not define was present.
    UnknownField {
        /// Field name.
        field: String,
    },
    /// The document version is newer or older than this build understands.
    UnsupportedVersion {
        /// Version found in the document.
        found: u64,
    },
    /// A chord string was malformed.
    InvalidChord {
        /// Original text.
        text: String,
        /// What was wrong.
        reason: String,
    },
    /// A printable key was bound without a modifier.
    BarePrintableKey {
        /// Canonical chord text.
        chord: String,
    },
    /// A binding had no command.
    EmptyCommand,
    /// A binding named a command the registry does not have.
    UnknownCommand {
        /// Command text.
        command: String,
    },
    /// A text field was empty or too long.
    TextTooLong {
        /// Field name.
        field: &'static str,
    },
    /// A command id or argument carried control characters.
    InvalidCommandText {
        /// Offending text.
        command: String,
    },
    /// A context id was unknown.
    InvalidContext {
        /// Original text.
        text: String,
    },
    /// A preset id was unknown.
    InvalidPreset {
        /// Original text.
        text: String,
    },
    /// The document could not be written as JSON.
    Serialize {
        /// Serializer detail.
        detail: String,
    },
    /// A binding index was outside the document.
    BindingIndex {
        /// Requested index.
        index: usize,
    },
    /// More bindings than [`MAX_BINDINGS`].
    TooManyBindings,
}

impl fmt::Display for KeymapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson { detail } => write!(f, "the keymap file is not valid JSON: {detail}"),
            Self::NotAnObject => write!(f, "the keymap file must contain one JSON object"),
            Self::MissingField { field } => write!(f, "the keymap file is missing `{field}`"),
            Self::WrongType { field, expected } => {
                write!(f, "`{field}` must be {expected}")
            }
            Self::UnknownField { field } => {
                write!(f, "`{field}` is not a keymap field in version {KEYMAP_VERSION}")
            }
            Self::UnsupportedVersion { found } => write!(
                f,
                "keymap version {found} is not supported (this build reads version {KEYMAP_VERSION})"
            ),
            Self::InvalidChord { text, reason } => {
                write!(f, "`{text}` is not a key chord: {reason}")
            }
            Self::BarePrintableKey { chord } => write!(
                f,
                "`{chord}` is a printable key without a modifier; the command line owns those"
            ),
            Self::EmptyCommand => write!(f, "a binding has no command"),
            Self::UnknownCommand { command } => {
                write!(f, "`{command}` is not a command in the registry")
            }
            Self::TextTooLong { field } => write!(f, "`{field}` is empty or too long"),
            Self::InvalidCommandText { command } => {
                write!(f, "`{command}` contains control characters")
            }
            Self::InvalidContext { text } => write!(f, "`{text}` is not a keymap context"),
            Self::InvalidPreset { text } => write!(f, "`{text}` is not a keymap preset"),
            Self::Serialize { detail } => write!(f, "the keymap could not be written: {detail}"),
            Self::BindingIndex { index } => write!(f, "there is no binding at index {index}"),
            Self::TooManyBindings => {
                write!(f, "the keymap has more than {MAX_BINDINGS} bindings")
            }
        }
    }
}

impl std::error::Error for KeymapError {}

/// Reason a chord is reserved by the operating system, if it is.
///
/// The list is deliberately small and documented in
/// `docs/KEYBOARD_CUSTOMIZATION.md`; `None` never promises the chord is free.
pub fn os_reserved(chord: KeyChord, platform: Platform) -> Option<&'static str> {
    let resolved = chord.resolve(platform);
    let bare = !resolved.alt && !resolved.shift;
    match platform {
        Platform::MacOs => {
            let command_only = resolved.meta && !resolved.ctrl && !resolved.alt;
            if command_only {
                match resolved.key {
                    KeyCode::Letter(b'Q') => return Some("the system Quit shortcut"),
                    KeyCode::Letter(b'W') => return Some("the system Close Window shortcut"),
                    KeyCode::Letter(b'H') => {
                        return Some("the system Hide Application shortcut");
                    }
                    KeyCode::Letter(b'M') => return Some("the system Minimize shortcut"),
                    KeyCode::Named(NamedKey::Tab) => {
                        return Some("the system application switcher");
                    }
                    KeyCode::Named(NamedKey::Space) => return Some("Spotlight"),
                    KeyCode::Punctuation(Punctuation::Comma) => {
                        return Some("the Preferences convention");
                    }
                    KeyCode::Punctuation(Punctuation::Backquote) => {
                        return Some("the system window cycle");
                    }
                    _ => {}
                }
            }
            if resolved.ctrl && !resolved.meta && bare {
                match resolved.key {
                    KeyCode::Named(NamedKey::ArrowLeft)
                    | KeyCode::Named(NamedKey::ArrowRight)
                    | KeyCode::Named(NamedKey::ArrowUp)
                    | KeyCode::Named(NamedKey::ArrowDown) => {
                        return Some("a system window-management shortcut");
                    }
                    _ => {}
                }
            }
        }
        Platform::Windows => {
            if resolved.alt && !resolved.ctrl && !resolved.meta {
                match resolved.key {
                    KeyCode::Function(4) => return Some("the system Close Window shortcut"),
                    KeyCode::Named(NamedKey::Tab) => {
                        return Some("the system application switcher");
                    }
                    _ => {}
                }
            }
            if resolved.ctrl && resolved.alt && resolved.key == KeyCode::Named(NamedKey::Delete) {
                return Some("the system security shortcut");
            }
        }
        Platform::Linux => {
            if resolved.alt && !resolved.ctrl && !resolved.meta {
                match resolved.key {
                    KeyCode::Function(4) => return Some("the system Close Window shortcut"),
                    KeyCode::Named(NamedKey::Tab) => {
                        return Some("the system application switcher");
                    }
                    _ => {}
                }
            }
            if resolved.ctrl && resolved.alt && resolved.key == KeyCode::Named(NamedKey::Delete) {
                return Some("the system session shortcut");
            }
        }
    }
    None
}

/// A single modifier token for display in the recorder's help text.
pub fn modifier_tokens(platform: Platform) -> Vec<&'static str> {
    match platform {
        Platform::MacOs => vec!["⌃", "⌥", "⇧", "⌘"],
        Platform::Windows | Platform::Linux => vec!["Ctrl", "Alt", "Shift", "Meta"],
    }
}

/// Map one host modifier bitmask (the `keymap_policy` `MOD_*` flags) to the
/// abstract model.
pub fn modifiers_from_host_bits(bits: u32) -> Modifiers {
    Modifiers {
        primary: bits & crate::keymap_policy::MOD_CTRL != 0,
        ctrl: false,
        alt: bits & crate::keymap_policy::MOD_ALT != 0,
        shift: bits & crate::keymap_policy::MOD_SHIFT != 0,
        meta: bits & crate::keymap_policy::MOD_OSKEY != 0,
    }
}
