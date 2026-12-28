//! `Dir`: which options are offered, what typed text or an option means, and every message.
//!
//! The host samples the exact geometry, draws the arrows and flips through its one Undo
//! record. It passes one row per object showing a direction (curve or surface), their names
//! and the typed text; [`decide`] answers with one action, the rows it applies to and the
//! message. Rules are MEASURED from the reference help (commands/dir.htm): a single object
//! offers `Flip`, several offer `FlipAll`, the surface options need a surface, a typed or
//! clicked object name flips that object and Enter ends the command. UReverse/VReverse/SwapUV
//! (one surface) and FlipU/FlipV/SwapUV (all surfaces) reverse or swap the parameter
//! directions exactly; Mode/NextMode are refused by name until they exist.
use crate::{CAPACITY, MALFORMED};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Object rows.
pub const DIR_CURVE: u8 = 0;
pub const DIR_SURFACE: u8 = 1;

/// Phases: the options offered now (one per message line), the selection just shown, one
/// chosen option, and typed text (empty = Enter).
pub const DIR_OPTIONS: u32 = 0;
pub const DIR_SHOWN: u32 = 1;
pub const DIR_OPTION: u32 = 2;
pub const DIR_INPUT: u32 = 3;

/// Actions: print the message and keep running, print it and end, flip the rows, or the
/// text is exactly the option named by the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DirAction {
    Stay = 0,
    Done = 1,
    Flip = 2,
    Choose = 3,
    /// Reverse or swap the parameter directions of the rows: the message is the operation
    /// (`UReverse`, `VReverse` or `SwapUV`).
    Param = 4,
}
use DirAction::*;

const OPTIONS: [&str; 10] = [
    "Flip",
    "FlipAll",
    "FlipNormal",
    "UReverse",
    "VReverse",
    "SwapUV",
    "FlipU",
    "FlipV",
    "Mode",
    "NextMode",
];
type Decision = (DirAction, Vec<usize>, String);

fn stay(message: impl Into<String>) -> Decision {
    (Stay, Vec::new(), message.into())
}
fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

/// Decide one phase over `names` (one per row of `kinds`); `None` is a malformed request.
pub fn decide(
    phase: u32,
    flipped: usize,
    kinds: &[u8],
    names: &[&str],
    text: &str,
) -> Option<Decision> {
    if names.len() != kinds.len() || kinds.iter().any(|&k| k > DIR_SURFACE) {
        return None;
    }
    let count = kinds.len();
    let all = || (0..count).collect::<Vec<_>>();
    let flip = |rows| (Flip, rows, String::new());
    Some(match phase {
        DIR_OPTIONS => stay(match (count, kinds.contains(&DIR_SURFACE)) {
            (0, _) => "",
            (1, false) => "Flip",
            (1, true) => "UReverse\nVReverse\nSwapUV\nFlip",
            (_, false) => "FlipAll",
            (_, true) => "FlipAll\nNextMode\nMode\nFlipU\nFlipV\nFlipNormal\nSwapUV",
        }),
        DIR_SHOWN if count == 0 => (
            Done,
            Vec::new(),
            "Dir: nothing to show a direction on".into(),
        ),
        DIR_SHOWN => stay(format!(
            "Dir: showing the direction of {count} object{} -- click an object to flip it",
            plural(count)
        )),
        DIR_OPTION if !OPTIONS.contains(&text) => return None,
        DIR_OPTION if count == 0 => {
            stay(format!("Dir: select the objects first, then choose {text}"))
        }
        DIR_OPTION => match text {
            "Flip" if count == 1 => flip(all()),
            "Flip" => stay("Dir: Flip applies to a single object -- use FlipAll"),
            "FlipAll" => flip(all()),
            "FlipNormal" => {
                let mut rows = all();
                rows.retain(|&row| kinds[row] == DIR_SURFACE);
                if rows.is_empty() {
                    stay("Dir: FlipNormal applies to surfaces -- none are selected")
                } else {
                    flip(rows)
                }
            }
            // Exact parameter operations: one surface (UReverse/VReverse/SwapUV) or every
            // selected surface (FlipU/FlipV/SwapUV) -- MEASURED, commands/dir.htm.
            "UReverse" | "VReverse" | "SwapUV" | "FlipU" | "FlipV" => {
                let single = matches!(text, "UReverse" | "VReverse");
                let mut rows = all();
                rows.retain(|&row| kinds[row] == DIR_SURFACE);
                if rows.is_empty() {
                    stay(format!(
                        "Dir: {text} applies to surfaces -- none are selected"
                    ))
                } else if single && count > 1 {
                    let all_form = if text == "UReverse" { "FlipU" } else { "FlipV" };
                    stay(format!(
                        "Dir: {text} applies to a single surface -- use {all_form}"
                    ))
                } else {
                    let op = match text {
                        "FlipU" => "UReverse",
                        "FlipV" => "VReverse",
                        op => op,
                    };
                    (Param, rows, op.to_string())
                }
            }
            _ => stay(format!("Dir: {text} is not implemented yet")),
        },
        DIR_INPUT if text.is_empty() => (
            Done,
            Vec::new(),
            format!("Dir: {flipped} object{} flipped", plural(flipped)),
        ),
        DIR_INPUT => {
            let wanted = text.to_lowercase();
            // A full option name wins over its longer siblings and over an object's name.
            if let Some(name) = OPTIONS.iter().find(|o| o.to_lowercase() == wanted) {
                (Choose, Vec::new(), name.to_string())
            } else if let Some(row) = names.iter().position(|n| n.to_lowercase() == wanted) {
                flip(vec![row])
            } else {
                stay(format!(
                    "Dir: {text} is not one of the objects showing a direction"
                ))
            }
        }
        _ => return None,
    })
}

/// Decide one `Dir` phase. `text` is `count` object names, then the typed text, joined by
/// NUL. Writes the action digit, the rows (comma separated), one NUL and the message.
/// Returns the length written, or a negated NC_MALFORMED / NC_CAPACITY (nothing written).
///
/// # Safety
/// Every pointer must cover its length; `kinds` may be null only when `count` is 0.
#[no_mangle]
pub unsafe extern "C" fn nc_dir_plan(
    phase: u32,
    flipped: usize,
    kinds: *const u8,
    count: usize,
    text: *const u8,
    text_len: usize,
    out: *mut u8,
    capacity: usize,
) -> isize {
    let run = || {
        if (kinds.is_null() && count > 0)
            || (text.is_null() && text_len > 0)
            || out.is_null()
            || count > 1 << 20
            || text_len > 1 << 24
        {
            return None;
        }
        let slice = |pointer, length| match length {
            0 => &[][..],
            _ => std::slice::from_raw_parts(pointer, length),
        };
        let mut names: Vec<&str> = std::str::from_utf8(slice(text, text_len))
            .ok()?
            .split('\0')
            .collect();
        let typed = names.pop()?;
        let (action, rows, message) = decide(phase, flipped, slice(kinds, count), &names, typed)?;
        let rows: Vec<_> = rows.iter().map(usize::to_string).collect();
        Some(format!("{}{}\0{message}", action as u8, rows.join(",")))
    };
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(Some(reply)) if reply.len() <= capacity => {
            std::ptr::copy_nonoverlapping(reply.as_ptr(), out, reply.len());
            reply.len() as isize
        }
        Ok(Some(_)) => -(CAPACITY as isize),
        _ => -(MALFORMED as isize),
    }
}
