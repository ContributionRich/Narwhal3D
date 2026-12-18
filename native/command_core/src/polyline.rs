//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Polyline`: a variable-point command. MEASURED from `commands.py` `PolylineCmd` and the
//! base `Command` variable-point path:
//! * prompts "Start of polyline:", "Next point of polyline:", then from the third point
//!   "Next point of polyline. Press Enter when done:" (research_preview_14 P11);
//! * options `Close` (shown only once three points are placed), `Helpers` (toggle) and
//!   `Undo` (removes the last picked point without cancelling);
//! * autoclose: picking the start point again, within the document's absolute tolerance,
//!   after three other points closes the curve exactly (the last point becomes the start);
//! * Enter finishes; fewer than two points answers "Need at least 2 points".
//!
//! Not here (host work): the Helpers tracking lines and Alt suspending autoclose.

use std::sync::Arc;

use crate::engine::{Error, Input};
use crate::protocol::{
    strip, Arg, Context, Descriptor, Next, OptionEvent, OptionKind, OptionSpec, Protocol, Step,
    Value,
};
use crate::text;

pub const NAME: &str = "Polyline";
pub const START_PROMPT: &str = "Start of polyline:";
pub const NEXT_PROMPT: &str = "Next point of polyline:";
pub const DONE_PROMPT: &str = "Next point of polyline. Press Enter when done:";
/// MEASURED `units.document_tolerance`: the 0.01 default when the host reports none.
pub const DEFAULT_TOLERANCE: f64 = 0.01;
/// MEASURED `PolylineCmd._close_and_build`: Close repeats the start unless it is this close.
const CLOSE_EPS: f64 = 1e-9;

const OPT_CLOSE: usize = 0;
const OPT_HELPERS: usize = 1;
const OPT_UNDO: usize = 2;

pub fn descriptor() -> Arc<Descriptor> {
    static DESC: std::sync::OnceLock<Arc<Descriptor>> = std::sync::OnceLock::new();
    DESC.get_or_init(|| {
        let mode = |name: &str| OptionSpec {
            name: name.into(),
            kind: OptionKind::Mode,
            default: None,
        };
        Arc::new(Descriptor {
            name: NAME.into(),
            steps: Vec::new(),
            variable_points: true,
            options: vec![
                mode("Close"),
                OptionSpec {
                    name: "Helpers".into(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(false)),
                },
                mode("Undo"),
            ],
            preselect_names: 0,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        })
    })
    .clone()
}

#[derive(Clone, Debug, PartialEq)]
pub struct PolylineState {
    /// The document's absolute tolerance (autoclose distance), model units.
    pub tolerance: f64,
}

impl Default for PolylineState {
    fn default() -> Self {
        Self {
            tolerance: DEFAULT_TOLERANCE,
        }
    }
}

/// The picked points so far, in order.
pub fn points(protocol: &Protocol) -> Vec<[f64; 3]> {
    protocol
        .args
        .iter()
        .filter_map(|a| match a {
            Arg::Point(p) => Some(*p),
            _ => None,
        })
        .collect()
}

/// `PolylineCmd.prompt`: the variable prompt, with Close offered only once it can close.
pub fn prompt(protocol: &Protocol) -> String {
    let n = protocol.args.len();
    let base = match n {
        0 => START_PROMPT,
        1 => NEXT_PROMPT,
        _ => DONE_PROMPT,
    };
    let shown: &[usize] = if n >= 3 {
        &[OPT_CLOSE, OPT_HELPERS, OPT_UNDO]
    } else {
        &[OPT_HELPERS, OPT_UNDO]
    };
    protocol.prompt_with_base_and_options(Some(base), Some(shown))
}

/// Whether the curve the payload describes is closed (`PolylineCurve.IsClosed`).
pub fn is_closed(points: &[[f64; 3]]) -> bool {
    points.len() >= 4 && points.first() == points.last()
}

impl PolylineState {
    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input,
        ctx: &Context,
    ) -> Result<Step, Error> {
        let before = protocol.args.len();
        let (step, event) = match input {
            Input::Cancel => return Ok(Step::finish(Some(format!("{NAME} cancelled")))),
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Point(p) => (protocol.feed_point(p).ok_or(Error::Unsupported)?, None),
            Input::Enter => protocol.feed_text_with_option_event("", ctx),
            Input::Text(t) | Input::TextWithCursor(t, _) => {
                protocol.feed_text_with_option_event(strip(t), ctx)
            }
        };
        if let Some(OptionEvent::Mode(name)) = event {
            return Ok(self.on_mode(protocol, &name));
        }
        if step.next == Next::Execute {
            return Ok(finish(protocol));
        }
        if step.next == Next::Continue && protocol.args.len() == before + 1 {
            return Ok(self.on_point(protocol).unwrap_or(step));
        }
        Ok(step)
    }

    /// `Command.on_point` with `autoclose = True`.
    fn on_point(&self, protocol: &mut Protocol) -> Option<Step> {
        let pts = points(protocol);
        if pts.len() < 4 {
            return None;
        }
        let (first, last) = (pts[0], pts[pts.len() - 1]);
        if text::dist(first, last) > self.tolerance {
            return None;
        }
        // Snap onto the exact start: first == last is what makes the curve closed.
        if let Some(a) = protocol.args.last_mut() {
            *a = Arg::Point(first);
        }
        Some(finish(protocol))
    }

    /// `PolylineCmd.on_mode`.
    fn on_mode(&self, protocol: &mut Protocol, name: &str) -> Step {
        match name {
            "Undo" => {
                if protocol.args.is_empty() {
                    return Step::stay(Some("Polyline: there is no point to undo".into()));
                }
                protocol.args.pop();
                Step::stay(Some(format!(
                    "Polyline: removed the last point ({} left)",
                    protocol.args.len()
                )))
            }
            "Close" => {
                let pts = points(protocol);
                if pts.len() < 3 {
                    return Step::stay(Some("Polyline: Close needs at least three points".into()));
                }
                if text::dist(pts[pts.len() - 1], pts[0]) > CLOSE_EPS {
                    protocol.args.push(Arg::Point(pts[0]));
                }
                finish(protocol)
            }
            other => Step::stay(Some(format!(
                "Polyline: the {other} option is not implemented yet"
            ))),
        }
    }
}

/// `PolylineCmd.execute`: fewer than two points ends the command with a message.
fn finish(protocol: &Protocol) -> Step {
    if protocol.args.len() < 2 {
        return Step::finish(Some("Need at least 2 points".into()));
    }
    Step::execute()
}
