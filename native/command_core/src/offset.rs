//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Offset` (curve): the curve, then "Side to offset:" with Distance, Loose, Corner, Trim,
//! Tolerance, BothSides, InCPlane, Cap, OutputLayer and SubCrv. MEASURED from
//! `commands.py` `OffsetCmd` (research_all_13 #092, research_preview_14 P47): a preselected
//! curve goes straight to the side prompt; a point there picks the SIDE and the curve is
//! offset by Distance; a number typed there SETS Distance and keeps the prompt; Distance must
//! be positive; Enter at the side prompt cancels.
//!
//! The effect carries the curve, the side point and the validated options. The offset itself
//! is `narwhal_pure_core::curve_offset` (lines, arcs, circles, polylines and line/arc
//! polycurves exact; a free-form curve fitted within Tolerance and said so), which the host
//! calls with the curve's exact NURBS and publishes in one Undo record.
//!
//! `SubCrv` (help: "Type subcrv to select part of a curve as input") asks for the curve, then
//! the start and the end of the part, with the prompts the other commands use, and comes back
//! to the side prompt. Only the host can evaluate the curve, so it checks the curve and the two
//! picks (`part_wanted` / `answer_part`) and cuts the exact part; the curve is only read.
//! OURS: at the side prompt the curve is already chosen, so `SubCrv` goes on with its start.

use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    strip, Arg, Context, Descriptor, OptionEvent, OptionHit, OptionKind, OptionSpec, Protocol,
    Step, StepKind, Value,
};
use crate::text;
use std::sync::{Arc, OnceLock};

const NAME: &str = "Offset";
/// MEASURED (reference first prompt).
pub const CURVE_PROMPT: &str = "Select curve to offset:";
pub const SIDE_PROMPT: &str = "Side to offset:";
pub const SHORTEN_PROMPT: &str = "Select curve to temporarily shorten:";
pub const START_PROMPT: &str = "Start of curve:";
pub const END_PROMPT: &str = "End of curve:";
pub const STEP_CURVE: usize = 0;
pub const STEP_SIDE: usize = 1;
/// While `SubCrv` is picking: the part's start, in place of the side.
const STEP_START: usize = 1;
/// MEASURED `OffsetCmd.on_option_set`.
pub const NOT_POSITIVE: &str = "Offset: the distance must be positive";

/// `NcDivideState.flags` as Offset reports it, and the effect's flag value (row 1).
pub const OFFSET_LOOSE: u32 = 1;
pub const OFFSET_TRIM: u32 = 2;
pub const OFFSET_BOTH_SIDES: u32 = 4;
pub const OFFSET_IN_CPLANE: u32 = 8;
pub const OFFSET_OUTPUT_LAYER_INPUT: u32 = 16;
/// OutputLayer was set in this session (MEASURED: Cap then keeps the Current layer only when
/// the user chose it explicitly).
pub const OFFSET_OUTPUT_LAYER_EXPLICIT: u32 = 32;

/// Refusals while Loose=Yes, where Corner and Tolerance are neither used nor shown.
pub const LOOSE_CORNER: &str = "Offset: Corner is not used while Loose=Yes";
pub const LOOSE_TOLERANCE: &str = "Offset: Tolerance is not used while Loose=Yes";
/// The descriptor's options without Corner and Tolerance.
const LOOSE_SHOWN: [usize; 8] = [0, 1, 3, 5, 6, 7, 8, 9];

pub const CORNERS: [&str; 4] = ["Sharp", "Round", "Smooth", "Chamfer"];
pub const CAPS: [&str; 3] = ["None", "Flat", "Round"];

/// One validated offset: the curve, the side point, the distance and the options.
#[derive(Clone, Debug, PartialEq)]
pub struct OffsetRequest {
    pub name: String,
    pub side: [f64; 3],
    pub distance: f64,
    pub tolerance: f64,
    pub flags: u32,
    pub corner: usize,
    pub cap: usize,
    /// The active CPlane's normal when InCPlane is on, else zero (the curve's own plane).
    pub normal: [f64; 3],
    /// `SubCrv`: the picked start and end of the part to offset; `None` is the whole curve.
    pub part: Option<[[f64; 3]; 2]>,
}

/// What the host must check for `SubCrv`: that `name` is a curve and, once both places are
/// picked, that the part between them can be cut.
#[derive(Clone, Debug, PartialEq)]
pub struct PartWanted {
    pub name: String,
    pub part: Option<[[f64; 3]; 2]>,
}

impl OffsetRequest {
    /// `nc_session_effect_points` rows: the side point, `[distance, tolerance, flags]`,
    /// `[corner, cap, 0]` (indices into `CORNERS` / `CAPS`), the InCPlane normal and, with
    /// `SubCrv`, the part's start and end.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        let mut rows = vec![
            self.side,
            [self.distance, self.tolerance, f64::from(self.flags)],
            [self.corner as f64, self.cap as f64, 0.0],
            self.normal,
        ];
        rows.extend(self.part.into_iter().flatten());
        rows
    }
}

/// MEASURED `OffsetCmd.steps` and `OffsetCmd.options`, in declaration order.
pub fn descriptor() -> Arc<Descriptor> {
    static OFFSET: OnceLock<Arc<Descriptor>> = OnceLock::new();
    OFFSET
        .get_or_init(|| {
            let toggle = |name: &str, on: bool| OptionSpec {
                name: name.into(),
                kind: OptionKind::Toggle,
                default: Some(Value::Bool(on)),
            };
            let choice = |name: &str, choices: &[&str]| OptionSpec {
                name: name.into(),
                kind: OptionKind::Enum(choices.iter().map(|c| (*c).into()).collect()),
                default: Some(Value::Text(choices[0].into())),
            };
            let number = |name: &str, v: f64| OptionSpec {
                name: name.into(),
                kind: OptionKind::NumberValue,
                default: Some(Value::Number(v)),
            };
            Arc::new(Descriptor {
                name: NAME.into(),
                steps: vec![
                    (CURVE_PROMPT.into(), StepKind::Objects),
                    (SIDE_PROMPT.into(), StepKind::DistanceOrPoint),
                ],
                variable_points: false,
                options: vec![
                    number("Distance", 1.0),
                    toggle("Loose", false),
                    choice("Corner", &CORNERS),
                    toggle("Trim", true),
                    number("Tolerance", 1e-3),
                    toggle("BothSides", false),
                    toggle("InCPlane", false),
                    choice("Cap", &CAPS),
                    choice("OutputLayer", &["Current", "Input"]),
                    OptionSpec {
                        name: "SubCrv".into(),
                        kind: OptionKind::Mode,
                        default: None,
                    },
                ],
                preselect_names: 1,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            })
        })
        .clone()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OffsetState {
    output_layer_explicit: bool,
    /// `SubCrv` is asking for the curve, the start or the end.
    picking: bool,
    /// The picked part, once `SubCrv` has both places.
    part: Option<[[f64; 3]; 2]>,
    /// The host has not checked the newest `SubCrv` answer yet.
    unchecked: bool,
}

fn toggle(protocol: &Protocol, name: &str) -> bool {
    matches!(protocol.option_value(name), Some(Value::Bool(true)))
}

fn number(protocol: &Protocol, name: &str, default: f64) -> f64 {
    match protocol.option_value(name) {
        Some(Value::Number(v)) => *v,
        _ => default,
    }
}

fn index_of(protocol: &Protocol, name: &str, choices: &[&str]) -> usize {
    match protocol.option_value(name) {
        Some(Value::Text(v)) => choices.iter().position(|c| c == v).unwrap_or(0),
        _ => 0,
    }
}

impl OffsetState {
    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        Ok(match input {
            Input::Cancel => Step::finish(Some(format!("{NAME} cancelled"))),
            Input::Point(p)
                if !protocol.has_pending_option() && protocol.step_index >= STEP_SIDE =>
            {
                let step = protocol.advance_arg(Arg::Point(p));
                self.picked(protocol, step)
            }
            Input::Point(_) | Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => self.text(protocol, "", ctx)?,
            Input::Text(t) | Input::TextWithCursor(t, _) => self.text(protocol, t, ctx)?,
        })
    }

    /// `SubCrv`: the curve (unless the side prompt already has it), then the part's two ends.
    fn start_part(&mut self, protocol: &mut Protocol) -> Step {
        protocol.set_steps(vec![
            (SHORTEN_PROMPT.into(), StepKind::Objects),
            (START_PROMPT.into(), StepKind::Point),
            (END_PROMPT.into(), StepKind::Point),
        ]);
        protocol.args.truncate(STEP_START);
        protocol.step_index = protocol.args.len();
        self.picking = true;
        self.part = None;
        self.unchecked = protocol.step_index == STEP_START;
        Step::stay(None)
    }

    /// After an answer while `SubCrv` is picking: with both ends the command is back at its
    /// side prompt, holding the part.
    fn picked(&mut self, protocol: &mut Protocol, step: Step) -> Step {
        if !self.picking {
            return step;
        }
        if let [_, Arg::Point(start), Arg::Point(end)] = protocol.args[..] {
            self.part = Some([start, end]);
            self.picking = false;
            self.unchecked = true;
            protocol.reset_steps();
            protocol.args.truncate(STEP_SIDE);
            protocol.step_index = STEP_SIDE;
            return Step::stay(None);
        }
        step
    }

    /// Whether `SubCrv` is asking for its curve, start or end.
    pub fn picking(&self) -> bool {
        self.picking
    }

    /// The `SubCrv` answer the host must check now ([`Self::answer_part`]).
    pub fn part_wanted(&self, protocol: &Protocol) -> Option<PartWanted> {
        let Some(Arg::Text(name)) = protocol.args.first().filter(|_| self.unchecked) else {
            return None;
        };
        Some(PartWanted {
            name: name.clone(),
            part: self.part,
        })
    }

    /// The host's answer to [`Self::part_wanted`]: `None` accepts. A refusal is shown, and a
    /// wrong curve is asked for again, as are the places of a part that cannot be cut.
    pub fn answer_part(&mut self, protocol: &mut Protocol, refusal: Option<String>) -> Step {
        if refusal.is_some() {
            if self.part.is_none() {
                protocol.args.clear();
            }
            self.start_part(protocol);
        }
        self.unchecked = false;
        Step::stay(refusal)
    }

    fn text(
        &mut self,
        protocol: &mut Protocol,
        line: &str,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let raw = strip(line);
        if protocol.peek_mode(line, ctx) == Some("SubCrv") {
            return Ok(self.start_part(protocol));
        }
        if !self.picking
            && protocol.step_index == STEP_SIDE
            && !protocol.has_pending_option()
            && !raw.is_empty()
        {
            // MEASURED (research_preview_14 P47): a number at the side prompt SETS Distance.
            if let Ok(v) = text::parse_number(raw, ctx.model_unit) {
                return Ok(if v > 0.0 {
                    protocol.set_option_value("Distance", Value::Number(v));
                    Step::stay(None)
                } else {
                    Step::stay(Some(NOT_POSITIVE.into()))
                });
            }
        }
        if toggle(protocol, "Loose") && !protocol.has_pending_option() {
            let hit = match protocol.match_option(raw) {
                OptionHit::Set(i, _) | OptionHit::NeedsValue(i) => {
                    protocol.descriptor().options[i].name.as_str()
                }
                _ => "",
            };
            match hit {
                "Corner" => return Ok(Step::stay(Some(LOOSE_CORNER.into()))),
                "Tolerance" => return Ok(Step::stay(Some(LOOSE_TOLERANCE.into()))),
                _ => {}
            }
        }
        let before = number(protocol, "Distance", 1.0);
        let had = protocol.args.len();
        let (mut step, event) = protocol.feed_text_with_option_event(line, ctx);
        match event {
            Some(OptionEvent::Set(name, value))
                if name == "Distance" && !matches!(value, Value::Number(d) if d > 0.0) =>
            {
                protocol.set_option_value("Distance", Value::Number(before));
                step.message = Some(NOT_POSITIVE.into());
            }
            Some(OptionEvent::Set(name, _)) if name == "OutputLayer" => {
                self.output_layer_explicit = true;
            }
            _ => {}
        }
        if self.picking && had == STEP_CURVE && protocol.args.len() == STEP_START {
            self.unchecked = true;
        }
        Ok(self.picked(protocol, step))
    }

    /// The prompt: Loose=Yes hides the options it does not use, and `SubCrv`'s own prompts
    /// show none.
    pub fn prompt(&self, protocol: &Protocol) -> String {
        if self.picking {
            return protocol.prompt_with_base_and_options(None, Some(&[]));
        }
        let shown = toggle(protocol, "Loose").then_some(&LOOSE_SHOWN[..]);
        protocol.prompt_with_base_and_options(None, shown)
    }

    /// The flag word of `NcDivideState.flags` and effect row 1.
    pub fn flags(&self, protocol: &Protocol) -> u32 {
        let mut flags = 0;
        for (on, bit) in [
            (toggle(protocol, "Loose"), OFFSET_LOOSE),
            (toggle(protocol, "Trim"), OFFSET_TRIM),
            (toggle(protocol, "BothSides"), OFFSET_BOTH_SIDES),
            (toggle(protocol, "InCPlane"), OFFSET_IN_CPLANE),
            (
                index_of(protocol, "OutputLayer", &["Current", "Input"]) == 1,
                OFFSET_OUTPUT_LAYER_INPUT,
            ),
            (self.output_layer_explicit, OFFSET_OUTPUT_LAYER_EXPLICIT),
        ] {
            if on {
                flags |= bit;
            }
        }
        flags
    }

    /// MEASURED `OffsetCmd.execute`'s inputs; `normal` is the active CPlane's z axis.
    pub fn payload(&self, protocol: &Protocol, normal: [f64; 3]) -> Result<Payload, String> {
        let name = match protocol.args.first() {
            Some(Arg::Text(n)) if !n.is_empty() => n.clone(),
            _ => return Err(format!("No curve named {}", text::repr(""))),
        };
        let Some(Arg::Point(side)) = protocol.args.get(STEP_SIDE) else {
            return Err(format!("{NAME}: there is no side to offset to"));
        };
        let distance = number(protocol, "Distance", 1.0);
        if !(distance > 0.0 && distance.is_finite()) {
            return Err(NOT_POSITIVE.into());
        }
        let tolerance = number(protocol, "Tolerance", 1e-3);
        let flags = self.flags(protocol);
        Ok(Payload::CreateOffsetCurve(OffsetRequest {
            name,
            side: *side,
            distance,
            tolerance,
            flags,
            corner: index_of(protocol, "Corner", &CORNERS),
            cap: index_of(protocol, "Cap", &CAPS),
            normal: if flags & OFFSET_IN_CPLANE != 0 {
                normal
            } else {
                [0.0; 3]
            },
            part: self.part,
        }))
    }

    /// `(role, flags, distance, names)` for `NcDivideState`: role is the pending option's
    /// index + 1 (0 = answering the step).
    pub fn snapshot(&self, protocol: &Protocol) -> (u32, u32, f64, Vec<String>) {
        let role = protocol.pending_option().map_or(0, |i| i as u32 + 1);
        let names = match protocol.args.first() {
            Some(Arg::Text(n)) => vec![n.clone()],
            _ => Vec::new(),
        };
        (
            role,
            self.flags(protocol),
            number(protocol, "Distance", 1.0),
            names,
        )
    }
}
