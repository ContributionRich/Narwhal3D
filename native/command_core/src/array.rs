//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Array` (#006): the rectangular X x Y x Z array in the active CPlane. MEASURED from the
//! retired `commands.py` `ArrayLinearCmd` (research_all_13 #006, research_preview_14 P28):
//! the three counts (Enter = the last counts, remembered by the host registry), the spacing
//! steps that depend on them, the unit cell picked at "Unit cell or X spacing", the Enter
//! defaults of the Y and Z spacings, "Press Enter to accept" and the exact offsets of every
//! copy (`narwhal_pure_core::array_linear`). The host only copies the objects.

use crate::engine::{Error, Input, Payload};
use crate::protocol::{strip, Arg, Context, Descriptor, Protocol, Step, StepKind};
use crate::text;
use narwhal_pure_core::array_linear::{
    compute_linear_offsets, resolve_default_spacing, validate_spacing, ArrayLinearError,
    SpacingAxis,
};
use std::sync::{Arc, OnceLock};

const NAME: &str = "Array";
pub const SELECT: &str = "Select objects to array:";
pub const ACCEPT: &str = "Press Enter to accept:";
pub const UNIT_CELL: &str = "Unit cell or X spacing:";
pub const OTHER_CORNER: &str = "Other corner or length:";
pub const X_SPACING: &str = "X spacing or first reference point:";
pub const Y_SPACING: &str = "Y spacing or first reference point:";
pub const Z_SPACING: &str = "Z spacing or first reference point:";
const COUNTS: [&str; 3] = [
    "Number in X direction:",
    "Number in Y direction:",
    "Number in Z direction:",
];
/// MEASURED: the first counts default to 2 x 1 x 1, then to the last counts used.
pub const DEFAULT_COUNTS: [u32; 3] = [2, 1, 1];

/// `NcArrayState.flags`.
pub const ARRAY_HAS_CORNER: u32 = 1;
pub const ARRAY_HAS_X: u32 = 2;
pub const ARRAY_HAS_Y: u32 = 4;
pub const ARRAY_HAS_Z: u32 = 8;

/// What the current prompt asks for (`NcArrayState.role`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Role {
    Select = 0,
    CountX = 1,
    CountY = 2,
    CountZ = 3,
    UnitCell = 4,
    OtherCorner = 5,
    XSpacing = 6,
    YSpacing = 7,
    ZSpacing = 8,
    Accept = 9,
}

impl Role {
    fn label(self) -> &'static str {
        match self {
            Self::Select => SELECT,
            Self::CountX => COUNTS[0],
            Self::CountY => COUNTS[1],
            Self::CountZ => COUNTS[2],
            Self::UnitCell => UNIT_CELL,
            Self::OtherCorner => OTHER_CORNER,
            Self::XSpacing => X_SPACING,
            Self::YSpacing => Y_SPACING,
            Self::ZSpacing => Z_SPACING,
            Self::Accept => ACCEPT,
        }
    }

    fn kind(self) -> StepKind {
        match self {
            Self::Select => StepKind::ObjectsMulti,
            Self::CountX | Self::CountY | Self::CountZ => StepKind::Number,
            Self::UnitCell | Self::OtherCorner => StepKind::Distance,
            Self::XSpacing | Self::YSpacing | Self::ZSpacing => StepKind::Number,
            Self::Accept => StepKind::Text,
        }
    }
}

/// One validated array: the objects and the translation of every copy (original excluded).
#[derive(Clone, Debug, PartialEq)]
pub struct ArrayRequest {
    pub names: Vec<String>,
    pub offsets: Vec<[f64; 3]>,
}

/// Read-only state for the host's prompt mirror and the live preview.
#[derive(Clone, Debug, PartialEq)]
pub struct ArraySnapshot {
    pub role: Role,
    pub step_index: usize,
    pub step_count: usize,
    pub flags: u32,
    pub counts: [u32; 3],
    pub spacings: [f64; 3],
    pub corner: [f64; 3],
    pub names: Vec<String>,
}

pub fn descriptor() -> Arc<Descriptor> {
    static ARRAY: OnceLock<Arc<Descriptor>> = OnceLock::new();
    ARRAY
        .get_or_init(|| {
            Arc::new(Descriptor {
                name: NAME.into(),
                steps: [Role::Select, Role::CountX, Role::CountY, Role::CountZ]
                    .iter()
                    .map(|r| (r.label().to_owned(), r.kind()))
                    .collect(),
                variable_points: false,
                options: Vec::new(),
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            })
        })
        .clone()
}

fn refusal(error: ArrayLinearError) -> String {
    match error {
        ArrayLinearError::ZeroSpacing => "Array: spacing must be non-zero".into(),
        ArrayLinearError::NonFiniteInput => {
            "Array: spacing must be a finite non-zero number".into()
        }
        _ => "Array: invalid counts, spacings, or CPlane axes".into(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArrayState {
    /// The counts' Enter defaults (the last counts used).
    last: [u32; 3],
    /// The entered counts, once all three are in.
    counts: Option<[u32; 3]>,
    roles: Vec<Role>,
    spacings: [Option<f64>; 3],
    corner: Option<[f64; 3]>,
}

impl Default for ArrayState {
    fn default() -> Self {
        Self::new(DEFAULT_COUNTS)
    }
}

impl ArrayState {
    pub fn new(last: [u32; 3]) -> Self {
        Self {
            last,
            counts: None,
            roles: vec![Role::Select, Role::CountX, Role::CountY, Role::CountZ],
            spacings: [None; 3],
            corner: None,
        }
    }

    /// The counts to remember once they are all entered (the registry's next defaults).
    pub fn remembered(&self) -> Option<[u32; 3]> {
        self.counts
    }

    pub fn role(&self, protocol: &Protocol) -> Role {
        self.roles
            .get(protocol.step_index)
            .copied()
            .unwrap_or(Role::Accept)
    }

    /// MEASURED `ArrayLinearCmd._spacing_default` (the prompt's `<v>` and Enter value).
    fn spacing_default(&self, role: Role) -> Option<f64> {
        let [nx, ny, nz] = self.counts?;
        let axis = match role {
            Role::UnitCell | Role::XSpacing => SpacingAxis::X,
            Role::YSpacing => SpacingAxis::Y,
            Role::ZSpacing => SpacingAxis::Z,
            _ => return None,
        };
        let [sx, sy, _] = self.spacings;
        resolve_default_spacing(nx, ny, nz, axis, sx, sy).ok()
    }

    /// Rewrite the step labels with their `<default>` (MEASURED `ArrayLinearCmd.prompt`).
    pub fn sync(&self, protocol: &mut Protocol) {
        let steps = self
            .roles
            .iter()
            .map(|&role| {
                let label = role.label();
                let default = match role {
                    Role::CountX | Role::CountY | Role::CountZ => {
                        Some(text::format_g(f64::from(self.last[role as usize - 1])))
                    }
                    _ => self.spacing_default(role).map(text::format_g),
                };
                let label = match default {
                    Some(d) => format!("{} <{d}>:", &label[..label.len() - 1]),
                    None => label.to_owned(),
                };
                (label, role.kind())
            })
            .collect();
        protocol.set_steps(steps);
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let step = match input {
            Input::Cancel => Step::finish(Some(format!("{NAME} cancelled"))),
            Input::Point(p) => match self.role(protocol) {
                Role::UnitCell => self.begin_cell(protocol, p),
                Role::OtherCorner => self.finish_cell(protocol, p, ctx),
                _ => return Err(Error::Malformed),
            },
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Enter => self.text(protocol, "", ctx),
            Input::Text(t) | Input::TextWithCursor(t, _) => self.text(protocol, t, ctx),
        };
        self.sync(protocol);
        Ok(step)
    }

    fn cancel() -> Step {
        Step::finish(Some(format!("{NAME} cancelled")))
    }

    fn text(&mut self, protocol: &mut Protocol, line: &str, ctx: &Context<'_>) -> Step {
        let raw = strip(line);
        let number = text::parse_number(raw, ctx.model_unit).ok();
        let role = self.role(protocol);
        match role {
            Role::Select => protocol.feed_text(line, ctx),
            Role::CountX | Role::CountY | Role::CountZ => {
                let i = role as usize - 1;
                let value = if raw.is_empty() {
                    f64::from(self.last[i])
                } else {
                    match number {
                        None => {
                            return Step::stay(Some(format!("{} is not a number", text::repr(raw))))
                        }
                        Some(v) if v != v.trunc() || v < 1.0 || v > f64::from(u32::MAX) => {
                            return Step::stay(Some(
                                "Number must be bigger than or equal to 1".into(),
                            ))
                        }
                        Some(v) => v,
                    }
                };
                let step = protocol.advance_arg(Arg::Number(value));
                if role == Role::CountZ {
                    self.add_spacing_steps(protocol);
                    return Step::stay(None);
                }
                step
            }
            Role::Accept if raw.is_empty() => Step::execute(),
            Role::Accept => Step::stay(Some(format!("{NAME}: press Enter to accept"))),
            _ if raw.is_empty() => match self.spacing_default(role) {
                Some(v) => self.spacing(protocol, role, v),
                None => Self::cancel(),
            },
            Role::UnitCell => match number {
                Some(v) => self.spacing(protocol, role, v),
                None => match text::parse_point(raw, &ctx.cplane, None, ctx.model_unit) {
                    Ok(p) => self.begin_cell(protocol, p),
                    Err(e) => Step::stay(Some(e)),
                },
            },
            Role::OtherCorner => match number {
                Some(v) => self.typed_length(protocol, v),
                None => match text::parse_point(raw, &ctx.cplane, self.corner, ctx.model_unit) {
                    Ok(p) => self.finish_cell(protocol, p, ctx),
                    Err(e) => Step::stay(Some(e)),
                },
            },
            _ => match number {
                Some(v) => self.spacing(protocol, role, v),
                None => Step::stay(Some(
                    "Array: reference-point spacing and the unit cell are not implemented yet \
                     -- type the spacing"
                        .into(),
                )),
            },
        }
    }

    /// MEASURED `ArrayLinearCmd._add_spacing_steps`.
    fn add_spacing_steps(&mut self, protocol: &Protocol) {
        let count = |i: usize| match protocol.args.get(i + 1) {
            Some(Arg::Number(v)) => *v as u32,
            _ => 1,
        };
        let counts = [count(0), count(1), count(2)];
        let [nx, ny, nz] = counts;
        self.counts = Some(counts);
        self.last = counts;
        self.roles.truncate(4);
        if nx > 1 && ny > 1 {
            self.roles.push(Role::UnitCell);
        } else if nx > 1 {
            self.roles.push(Role::XSpacing);
        }
        if ny > 1 {
            self.roles.push(Role::YSpacing);
        }
        if nz > 1 {
            self.roles.push(Role::ZSpacing);
        }
        self.roles.push(Role::Accept);
    }

    fn spacing(&mut self, protocol: &mut Protocol, role: Role, value: f64) -> Step {
        let value = match validate_spacing(value) {
            Ok(v) => v,
            Err(e) => return Step::stay(Some(refusal(e))),
        };
        let axis = match role {
            Role::YSpacing => 1,
            Role::ZSpacing => 2,
            _ => 0,
        };
        self.spacings[axis] = Some(value);
        protocol.advance_arg(Arg::Number(value))
    }

    /// A click (or typed point) at "Unit cell or X spacing" is the cell's first corner.
    fn begin_cell(&mut self, protocol: &mut Protocol, corner: [f64; 3]) -> Step {
        if self.counts.is_some_and(|c| c[2] > 1) {
            return Step::stay(Some(
                "Array: a unit cell with more than one Z level is not implemented yet -- type \
                 the spacings"
                    .into(),
            ));
        }
        self.corner = Some(corner);
        let at = protocol.step_index;
        self.roles.truncate(at);
        self.roles.extend([Role::OtherCorner, Role::Accept]);
        Step::stay(None)
    }

    /// A typed length at "Other corner or length" is the X spacing; Y (and Z) follow.
    fn typed_length(&mut self, protocol: &mut Protocol, value: f64) -> Step {
        let value = match validate_spacing(value) {
            Ok(v) => v,
            Err(e) => return Step::stay(Some(refusal(e))),
        };
        self.spacings[0] = Some(value);
        self.corner = None;
        let at = protocol.step_index;
        self.roles.truncate(at + 1);
        self.roles.push(Role::YSpacing);
        if self.counts.is_some_and(|c| c[2] > 1) {
            self.roles.push(Role::ZSpacing);
        }
        self.roles.push(Role::Accept);
        protocol.advance_arg(Arg::Number(value))
    }

    /// The other corner: the cell's size along the CPlane X and Y axes (signed).
    fn finish_cell(&mut self, protocol: &mut Protocol, p: [f64; 3], ctx: &Context<'_>) -> Step {
        let Some(c) = self.corner else {
            return Step::stay(None);
        };
        let d = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
        let dot = |a: [f64; 3]| d[0] * a[0] + d[1] * a[1] + d[2] * a[2];
        let (Ok(sx), Ok(sy)) = (
            validate_spacing(dot(ctx.cplane.x)),
            validate_spacing(dot(ctx.cplane.y)),
        ) else {
            return Step::stay(Some(
                "Array: the unit cell needs a width and a depth".into(),
            ));
        };
        self.spacings[0] = Some(sx);
        self.spacings[1] = Some(sy);
        protocol.advance_arg(Arg::Number(sx))
    }

    /// MEASURED `ArrayLinearCmd.execute`.
    pub fn payload(&self, protocol: &Protocol, ctx_axes: [[f64; 3]; 3]) -> Result<Payload, String> {
        let names = match protocol.args.first() {
            Some(Arg::Names(n)) if !n.is_empty() => n.clone(),
            Some(Arg::Text(n)) if !n.is_empty() => vec![n.clone()],
            _ => return Err("Nothing selected".into()),
        };
        let counts = self
            .counts
            .ok_or_else(|| refusal(ArrayLinearError::InvalidCount))?;
        let [nx, ny, nz] = counts;
        if u64::from(nx) * u64::from(ny) * u64::from(nz) < 2 {
            return Err("Array: 1 x 1 x 1 is only the original -- nothing was created".into());
        }
        let s = self.spacings.map(|v| v.unwrap_or(0.0));
        let offsets = compute_linear_offsets(counts, s, ctx_axes).map_err(refusal)?;
        Ok(Payload::CreateArray(ArrayRequest { names, offsets }))
    }

    pub fn snapshot(&self, protocol: &Protocol) -> ArraySnapshot {
        let mut flags = 0;
        for (on, bit) in [
            (self.corner.is_some(), ARRAY_HAS_CORNER),
            (self.spacings[0].is_some(), ARRAY_HAS_X),
            (self.spacings[1].is_some(), ARRAY_HAS_Y),
            (self.spacings[2].is_some(), ARRAY_HAS_Z),
        ] {
            if on {
                flags |= bit;
            }
        }
        ArraySnapshot {
            role: self.role(protocol),
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            flags,
            counts: self.counts.unwrap_or([0; 3]),
            spacings: self.spacings.map(|v| v.unwrap_or(0.0)),
            corner: self.corner.unwrap_or([0.0; 3]),
            names: match protocol.args.first() {
                Some(Arg::Names(n)) => n.clone(),
                Some(Arg::Text(n)) => vec![n.clone()],
                _ => Vec::new(),
            },
        }
    }
}

/// MEASURED `ArrayLinearCmd.execute` result; `text` is the created copy count in decimal.
pub fn applied_message(request: &ArrayRequest, text: &str) -> Option<String> {
    let made: usize = text.parse().ok()?;
    if made == 0 || text != made.to_string() || made > request.offsets.len() * request.names.len() {
        return None;
    }
    Some(format!("Created {made} array element(s)"))
}
