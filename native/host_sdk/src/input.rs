//! Normalized input encoding over the opaque scalar `Event` contract.
//!
//! `host_core` reserves `kind == 0` and treats nonzero `kind` and `u64 payload`
//! as application-defined scalar data. This module provides a deterministic,
//! lossless codec for normalized contributor extension inputs without inventing
//! Blender DNA/RNA bindings or duplicating `ui_core`/`command_core`.

use crate::abi::SdkError;

/// Reserved SDK event kind for normalized pointer motion.
pub const KIND_POINTER_MOVE: u32 = 1;
/// Reserved SDK event kind for normalized pointer/device button transitions.
pub const KIND_BUTTON: u32 = 2;
/// Reserved SDK event kind for normalized key transitions.
pub const KIND_KEY: u32 = 3;
/// Reserved SDK event kind for scheduled cooperative tick effects.
pub const KIND_SCHEDULED_TICK: u32 = 4;
/// First event kind available for extension-specific custom scalar events.
pub const KIND_CUSTOM_MIN: u32 = 100;

/// Bitmask for modifier keys carried in normalized input payloads.
pub const MOD_SHIFT: u16 = 1 << 0;
pub const MOD_CTRL: u16 = 1 << 1;
pub const MOD_ALT: u16 = 1 << 2;
pub const MOD_META: u16 = 1 << 3;
const MOD_KNOWN_MASK: u16 = MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_META;

/// Normalized scalar input event carried through `Event { kind, payload }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NormalizedInput {
    /// Fixed-point 1/16th-pixel coordinates `(x_q4, y_q4)` and modifier mask.
    PointerMove {
        x_q4: i16,
        y_q4: i16,
        modifiers: u16,
    },
    /// Button code, press/release state, and modifier mask.
    Button {
        code: u16,
        pressed: bool,
        modifiers: u16,
    },
    /// Key code, press/release state, auto-repeat flag, and modifier mask.
    Key {
        key_code: u32,
        pressed: bool,
        repeat: bool,
        modifiers: u16,
    },
    /// Cooperative scheduled effect tick with extension-defined tag and sequence.
    ScheduledTick { tag: u32, sequence: u32 },
    /// Application-defined custom scalar event (`kind >= KIND_CUSTOM_MIN`).
    Custom { kind: u32, payload: u64 },
}

impl NormalizedInput {
    /// Encode into `(kind, payload)` suitable for `abi_event`.
    pub fn encode(self) -> Result<(u32, u64), SdkError> {
        match self {
            Self::PointerMove {
                x_q4,
                y_q4,
                modifiers,
            } => {
                if (modifiers & !MOD_KNOWN_MASK) != 0 {
                    return Err(SdkError::Malformed);
                }
                let x = (x_q4 as u16) as u64;
                let y = (y_q4 as u16) as u64;
                let m = modifiers as u64;
                Ok((KIND_POINTER_MOVE, x | (y << 16) | (m << 32)))
            }
            Self::Button {
                code,
                pressed,
                modifiers,
            } => {
                if (modifiers & !MOD_KNOWN_MASK) != 0 {
                    return Err(SdkError::Malformed);
                }
                let c = code as u64;
                let p = u64::from(pressed);
                let m = modifiers as u64;
                Ok((KIND_BUTTON, c | (p << 16) | (m << 32)))
            }
            Self::Key {
                key_code,
                pressed,
                repeat,
                modifiers,
            } => {
                if (modifiers & !MOD_KNOWN_MASK) != 0 || (repeat && !pressed) {
                    return Err(SdkError::Malformed);
                }
                let k = key_code as u64;
                let flags = u64::from(pressed) | (u64::from(repeat) << 1);
                let m = modifiers as u64;
                Ok((KIND_KEY, k | (flags << 32) | (m << 48)))
            }
            Self::ScheduledTick { tag, sequence } => Ok((
                KIND_SCHEDULED_TICK,
                (tag as u64) | ((sequence as u64) << 32),
            )),
            Self::Custom { kind, payload } => {
                if kind < KIND_CUSTOM_MIN {
                    return Err(SdkError::Malformed);
                }
                Ok((kind, payload))
            }
        }
    }

    /// Decode `(kind, payload)` received from `Event`.
    pub fn decode(kind: u32, payload: u64) -> Result<Self, SdkError> {
        match kind {
            0 => Err(SdkError::Malformed),
            KIND_POINTER_MOVE => {
                if (payload >> 48) != 0 {
                    return Err(SdkError::Malformed);
                }
                let x_q4 = (payload & 0xFFFF) as u16 as i16;
                let y_q4 = ((payload >> 16) & 0xFFFF) as u16 as i16;
                let modifiers = ((payload >> 32) & 0xFFFF) as u16;
                if (modifiers & !MOD_KNOWN_MASK) != 0 {
                    return Err(SdkError::Malformed);
                }
                Ok(Self::PointerMove {
                    x_q4,
                    y_q4,
                    modifiers,
                })
            }
            KIND_BUTTON => {
                if (payload >> 48) != 0 {
                    return Err(SdkError::Malformed);
                }
                let code = (payload & 0xFFFF) as u16;
                let flag_word = ((payload >> 16) & 0xFFFF) as u16;
                if flag_word > 1 {
                    return Err(SdkError::Malformed);
                }
                let modifiers = ((payload >> 32) & 0xFFFF) as u16;
                if (modifiers & !MOD_KNOWN_MASK) != 0 {
                    return Err(SdkError::Malformed);
                }
                Ok(Self::Button {
                    code,
                    pressed: flag_word == 1,
                    modifiers,
                })
            }
            KIND_KEY => {
                let key_code = (payload & 0xFFFF_FFFF) as u32;
                let flags = ((payload >> 32) & 0xFFFF) as u16;
                if (flags & !0b11) != 0 {
                    return Err(SdkError::Malformed);
                }
                let pressed = (flags & 0b01) != 0;
                let repeat = (flags & 0b10) != 0;
                if repeat && !pressed {
                    return Err(SdkError::Malformed);
                }
                let modifiers = ((payload >> 48) & 0xFFFF) as u16;
                if (modifiers & !MOD_KNOWN_MASK) != 0 {
                    return Err(SdkError::Malformed);
                }
                Ok(Self::Key {
                    key_code,
                    pressed,
                    repeat,
                    modifiers,
                })
            }
            KIND_SCHEDULED_TICK => {
                let tag = (payload & 0xFFFF_FFFF) as u32;
                let sequence = (payload >> 32) as u32;
                Ok(Self::ScheduledTick { tag, sequence })
            }
            k if k >= KIND_CUSTOM_MIN => Ok(Self::Custom { kind: k, payload }),
            _ => Err(SdkError::Malformed),
        }
    }
}
