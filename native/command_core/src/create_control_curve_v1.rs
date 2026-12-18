//! `Curve` (`CurveCmd`) family-local V1 command session and exact-build packet.
//!
//! Offline native foundation for #632 (parent #200, exact-operation #210):
//! owns Degree 2/3 option handling, point collection, local pick Undo,
//! three-pick `Close` gating, Alt-suspended autoclose, sticky-degree
//! publication on `APPLIED`, the version=1 size-tagged typed packet
//! `create_control_curve_v1`, C-ABI serialization/claim/resolve endpoints, and
//! the exact NURBS consumer preflight/rollback contract.
//!
//! Production activation and Python `CurveCmd` retirement remain deferred until
//! actual-host SDK qualification (`bridge.make_polyline`, Undo/Redo, save/reload)
//! is completed; `CurveCmd` in `narwhal3d/commands.py` stays intact and is
//! ledgered as a `twin` in `native/source_tools/src/python_retirement.json`.
//!
//! Reference behavior: `commands/curve.htm` (`Curve`: control-point curve,
//! Degree=2/3, Close after three points, local Undo, Alt-suspended autoclose).
//! `OURS:` choices (not settled by reference help) match `CurveCmd` in
//! `narwhal3d/commands.py`:
//! - Initial sticky degree defaults to `3` when unset or invalid.
//! - Cancel or failure does not replace the last committed sticky degree.
//! - Local `Undo` at 0 points stays prompting with `"Curve: there is no point to undo"`.
//! - Closed output builds a periodic uniform curve from unique ordered control points.

use crate::protocol::{
    CPlane, Context, Descriptor, OptionHit, OptionKind, OptionSpec, Protocol, Value,
};
use crate::{
    text, ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, FAILED, LIMIT, MALFORMED, OK,
    OUT_OF_ORDER, STALE, VERSION_MISMATCH,
};
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{addr_of, addr_of_mut};
use std::sync::{Arc, Mutex, OnceLock};

/// Schema version of all V1 `create_control_curve_v1` records and packets.
pub const SCHEMA_VERSION_V1: u32 = 1;
/// Family discriminator for the control-point curve family.
pub const FAMILY_CONTROL_CURVE_V1: u32 = 1;
/// Operation discriminator for `create_control_curve_v1`.
pub const OP_CREATE_CONTROL_CURVE_V1: u32 = 1;
/// Fixed little-endian header size of a serialized `create_control_curve_v1` packet.
pub const PACKET_HEADER_SIZE_V1: usize = 104;
/// Byte size of one serialized 3D control point (`[f64; 3]`).
pub const POINT_WIRE_BYTES_V1: usize = 24;
/// Maximum control points accepted by one `create_control_curve_v1` session or packet.
pub const MAX_CONTROL_POINTS_V1: usize = 65_536;
/// Maximum UTF-8 bytes accepted for one input text field (display name, reason,
/// typed command text, or model unit). Reply output buffers (`prompt` and
/// `message`, e.g. `"Created {display_name}"`) can exceed `MAX_TEXT_BYTES_V1`;
/// callers must size reply buffers dynamically from the returned `prompt_len` and
/// `message_len` on `CAPACITY` rather than capping output buffers at this limit.
pub const MAX_TEXT_BYTES_V1: usize = 4_096;
/// Maximum concurrent FFI sessions in the family-local registry.
pub const MAX_SESSIONS_V1: usize = 64;
/// Default document coincidence tolerance when a session starts with default tolerance.
pub const DEFAULT_DOCUMENT_TOLERANCE_V1: f64 = 0.01;

/// Open clamped control-point NURBS curve construction.
pub const CONSTRUCTION_OPEN_V1: u32 = 0;
/// Periodic closed uniform control-point NURBS curve construction.
pub const CONSTRUCTION_PERIODIC_CLOSED_V1: u32 = 1;

/// Reply transition: session remains at prompt awaiting input.
pub const TRANSITION_PROMPT_V1: u32 = 1;
/// Reply transition: session emitted a claimable typed packet effect.
pub const TRANSITION_EFFECT_V1: u32 = 2;
/// Reply transition: effect applied and session completed.
pub const TRANSITION_DONE_V1: u32 = 3;
/// Reply transition: session cancelled without document changes.
pub const TRANSITION_CANCELLED_V1: u32 = 4;
/// Reply transition: command refused or effect failed without sticky-degree change.
pub const TRANSITION_FAILED_V1: u32 = 5;

/// Input kind: empty Enter confirmation.
pub const INPUT_ENTER_V1: u32 = 1;
/// Input kind: Esc / explicit Cancel.
pub const INPUT_CANCEL_V1: u32 = 2;
/// Input kind: typed command-line text (option or coordinate).
pub const INPUT_TEXT_V1: u32 = 3;
/// Input kind: host-resolved world 3D point pick.
pub const INPUT_POINT_V1: u32 = 4;
/// Input flag: Alt key held to suspend autoclose for this pick.
pub const INPUT_FLAG_SUSPEND_AUTOCLOSE_V1: u32 = 1;

/// Effect outcome: consumer committed the exact curve.
pub const OUTCOME_APPLIED_V1: u32 = 1;
/// Effect outcome: consumer refused/failed the build.
pub const OUTCOME_FAILED_V1: u32 = 2;
/// Effect outcome: consumer cancelled before committing.
pub const OUTCOME_CANCELLED_V1: u32 = 3;

/// Consumer capability bit: exact open control-point NURBS curve construction.
pub const CAPABILITY_EXACT_CONTROL_CURVE_V1: u32 = 1;
/// Consumer capability bit: exact periodic closed control-point NURBS curve construction.
pub const CAPABILITY_EXACT_PERIODIC_CURVE_V1: u32 = 2;
/// Full capability mask required by `Curve`.
pub const CAPABILITY_ALL_V1: u32 =
    CAPABILITY_EXACT_CONTROL_CURVE_V1 | CAPABILITY_EXACT_PERIODIC_CURVE_V1;

/// Three-dimensional point in model coordinates.
pub type Point3 = [f64; 3];
/// Stable 16-byte document or object identity.
pub type ObjectIdV1 = [u8; 16];

const MSG_NO_POINT_TO_UNDO: &str = "Curve: there is no point to undo";
const MSG_CLOSE_NEEDS_THREE: &str = "Curve: Close needs at least three points";
const MSG_NEED_TWO_POINTS: &str = "Need at least 2 points";
const MSG_CANCELLED: &str = "Curve cancelled";
const ZERO_AXIS_EPS: f64 = 1e-12;
const CPLANE_ORTHO_TOL: f64 = 1e-6;
const GEOMETRIC_CLOSED_EPS: f64 = 1e-9;

/// Open vs periodic closed curve construction mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CurveConstructionV1 {
    Open = CONSTRUCTION_OPEN_V1,
    PeriodicClosed = CONSTRUCTION_PERIODIC_CLOSED_V1,
}

impl CurveConstructionV1 {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            CONSTRUCTION_OPEN_V1 => Some(Self::Open),
            CONSTRUCTION_PERIODIC_CLOSED_V1 => Some(Self::PeriodicClosed),
            _ => None,
        }
    }
}

/// Errors produced by `CreateControlCurvePacketV1` construction, validation, or wire codec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PacketErrorV1 {
    UnsupportedVersion(u32),
    MalformedHeader(String),
    NonFiniteValue(String),
    InvalidBounds(String),
    InvalidDegree(String),
    DegeneratePeriodic(String),
    TruncatedOrTrailingBytes,
}

/// Versioned, size-tagged exact-build packet for `create_control_curve_v1`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateControlCurvePacketV1 {
    pub version: u32,
    pub header_size: u32,
    pub total_size: u32,
    pub family_id: u32,
    pub op_id: u32,
    pub reserved: u32,
    pub construction: CurveConstructionV1,
    pub requested_degree: u32,
    pub effective_degree: u32,
    pub document_tolerance: f64,
    pub document_id: ObjectIdV1,
    pub document_revision: u64,
    pub session_id: u64,
    pub request_id: u64,
    pub effect_id: u64,
    pub control_points: Vec<Point3>,
}

impl CreateControlCurvePacketV1 {
    /// Construct and validate a `create_control_curve_v1` packet from session state.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        construction: CurveConstructionV1,
        requested_degree: u32,
        document_tolerance: f64,
        document_id: ObjectIdV1,
        document_revision: u64,
        session_id: u64,
        request_id: u64,
        effect_id: u64,
        control_points: Vec<Point3>,
    ) -> Result<Self, PacketErrorV1> {
        let effective_degree =
            compute_effective_degree(construction, requested_degree, control_points.len())?;
        let total_size = packet_total_size(control_points.len())?;
        let packet = Self {
            version: SCHEMA_VERSION_V1,
            header_size: PACKET_HEADER_SIZE_V1 as u32,
            total_size,
            family_id: FAMILY_CONTROL_CURVE_V1,
            op_id: OP_CREATE_CONTROL_CURVE_V1,
            reserved: 0,
            construction,
            requested_degree,
            effective_degree,
            document_tolerance,
            document_id,
            document_revision,
            session_id,
            request_id,
            effect_id,
            control_points,
        };
        packet.validate()?;
        Ok(packet)
    }

    /// Validate schema version, header/total sizes, reserved bits, finite bounds, and invariants.
    pub fn validate(&self) -> Result<(), PacketErrorV1> {
        self.validate_wire_structure()?;
        let expected_effective = compute_effective_degree(
            self.construction,
            self.requested_degree,
            self.control_points.len(),
        )?;
        if self.effective_degree != expected_effective {
            return Err(PacketErrorV1::InvalidDegree(format!(
                "effective_degree {} does not match expected {}",
                self.effective_degree, expected_effective
            )));
        }
        Ok(())
    }

    fn validate_wire_structure(&self) -> Result<(), PacketErrorV1> {
        if self.version != SCHEMA_VERSION_V1 {
            return Err(PacketErrorV1::UnsupportedVersion(self.version));
        }
        if self.header_size as usize != PACKET_HEADER_SIZE_V1 {
            return Err(PacketErrorV1::MalformedHeader(format!(
                "header_size must be {PACKET_HEADER_SIZE_V1}"
            )));
        }
        let expected_total = packet_total_size(self.control_points.len())?;
        if self.total_size != expected_total {
            return Err(PacketErrorV1::MalformedHeader(format!(
                "total_size {} does not match expected {expected_total}",
                self.total_size
            )));
        }
        if self.family_id != FAMILY_CONTROL_CURVE_V1 || self.op_id != OP_CREATE_CONTROL_CURVE_V1 {
            return Err(PacketErrorV1::MalformedHeader(
                "unexpected family_id or op_id discriminator".into(),
            ));
        }
        if self.reserved != 0 {
            return Err(PacketErrorV1::MalformedHeader(
                "reserved header bits must be zero".into(),
            ));
        }
        if !self.document_tolerance.is_finite() || self.document_tolerance <= 0.0 {
            return Err(PacketErrorV1::NonFiniteValue(
                "document_tolerance must be finite and positive".into(),
            ));
        }
        if self.document_id == [0; 16]
            || self.session_id == 0
            || self.request_id == 0
            || self.effect_id == 0
        {
            return Err(PacketErrorV1::MalformedHeader(
                "document_id, session_id, request_id, and effect_id must be nonzero".into(),
            ));
        }
        if self.requested_degree != 2 && self.requested_degree != 3 {
            return Err(PacketErrorV1::InvalidDegree(format!(
                "requested_degree must be 2 or 3 (got {})",
                self.requested_degree
            )));
        }
        let min_pts = match self.construction {
            CurveConstructionV1::Open => 2,
            CurveConstructionV1::PeriodicClosed => 3,
        };
        if self.control_points.len() < min_pts || self.control_points.len() > MAX_CONTROL_POINTS_V1
        {
            return Err(PacketErrorV1::InvalidBounds(format!(
                "control_points len {} outside [{min_pts}, {MAX_CONTROL_POINTS_V1}]",
                self.control_points.len()
            )));
        }
        let max_allowed_effective = match self.construction {
            CurveConstructionV1::Open => self
                .requested_degree
                .min((self.control_points.len() - 1) as u32),
            CurveConstructionV1::PeriodicClosed => {
                self.requested_degree.min(self.control_points.len() as u32)
            }
        };
        if self.effective_degree == 0 || self.effective_degree > max_allowed_effective {
            return Err(PacketErrorV1::InvalidDegree(format!(
                "effective_degree {} outside 1..={max_allowed_effective}",
                self.effective_degree
            )));
        }
        for pt in &self.control_points {
            if !point_is_finite(*pt) {
                return Err(PacketErrorV1::NonFiniteValue(
                    "control point coordinates must be finite".into(),
                ));
            }
        }
        if self.construction == CurveConstructionV1::PeriodicClosed
            && points_all_coincident(&self.control_points, self.document_tolerance)
        {
            return Err(PacketErrorV1::DegeneratePeriodic(
                "periodic closed curve control points must not all coincide".into(),
            ));
        }
        Ok(())
    }

    /// Serialize this packet into a deterministic little-endian V1 wire byte vector.
    pub fn encode_v1(&self) -> Result<Vec<u8>, PacketErrorV1> {
        self.validate()?;
        let mut out = Vec::with_capacity(self.total_size as usize);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&self.header_size.to_le_bytes());
        out.extend_from_slice(&self.total_size.to_le_bytes());
        out.extend_from_slice(&self.family_id.to_le_bytes());
        out.extend_from_slice(&self.op_id.to_le_bytes());
        out.extend_from_slice(&self.reserved.to_le_bytes());
        out.extend_from_slice(&(self.construction as u32).to_le_bytes());
        out.extend_from_slice(&self.requested_degree.to_le_bytes());
        out.extend_from_slice(&self.effective_degree.to_le_bytes());
        out.extend_from_slice(&(self.control_points.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.document_tolerance.to_le_bytes());
        out.extend_from_slice(&self.document_id);
        out.extend_from_slice(&self.document_revision.to_le_bytes());
        out.extend_from_slice(&self.session_id.to_le_bytes());
        out.extend_from_slice(&self.request_id.to_le_bytes());
        out.extend_from_slice(&self.effect_id.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for [x, y, z] in &self.control_points {
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.extend_from_slice(&z.to_le_bytes());
        }
        Ok(out)
    }

    /// Decode and validate a wire-serialized V1 packet.
    pub fn decode_v1(bytes: &[u8]) -> Result<Self, PacketErrorV1> {
        let Some(header) = bytes.get(..PACKET_HEADER_SIZE_V1) else {
            return Err(PacketErrorV1::TruncatedOrTrailingBytes);
        };
        let version = read_u32_le(header, 0)?;
        if version != SCHEMA_VERSION_V1 {
            return Err(PacketErrorV1::UnsupportedVersion(version));
        }
        let header_size = read_u32_le(header, 4)?;
        if header_size as usize != PACKET_HEADER_SIZE_V1 {
            return Err(PacketErrorV1::MalformedHeader(
                "header_size mismatch".into(),
            ));
        }
        let total_size = read_u32_le(header, 8)?;
        let family_id = read_u32_le(header, 12)?;
        let op_id = read_u32_le(header, 16)?;
        let reserved = read_u32_le(header, 20)?;
        let construction_raw = read_u32_le(header, 24)?;
        let construction = CurveConstructionV1::from_raw(construction_raw).ok_or_else(|| {
            PacketErrorV1::MalformedHeader(format!("unknown construction {construction_raw}"))
        })?;
        let requested_degree = read_u32_le(header, 28)?;
        let effective_degree = read_u32_le(header, 32)?;
        let point_count = read_u32_le(header, 36)? as usize;
        if point_count > MAX_CONTROL_POINTS_V1 {
            return Err(PacketErrorV1::InvalidBounds(
                "point_count exceeds MAX_CONTROL_POINTS_V1".into(),
            ));
        }
        let document_tolerance = read_f64_le(header, 40)?;
        let document_id_slice = header
            .get(48..64)
            .ok_or(PacketErrorV1::TruncatedOrTrailingBytes)?;
        let mut document_id = [0u8; 16];
        document_id.copy_from_slice(document_id_slice);
        let document_revision = read_u64_le(header, 64)?;
        let session_id = read_u64_le(header, 72)?;
        let request_id = read_u64_le(header, 80)?;
        let effect_id = read_u64_le(header, 88)?;
        let reserved_tail1 = read_u32_le(header, 96)?;
        let reserved_tail2 = read_u32_le(header, 100)?;
        if reserved_tail1 != 0 || reserved_tail2 != 0 {
            return Err(PacketErrorV1::MalformedHeader(
                "reserved tail bits must be zero".into(),
            ));
        }
        let expected_total = packet_total_size(point_count)?;
        if total_size != expected_total || bytes.len() != expected_total as usize {
            return Err(PacketErrorV1::TruncatedOrTrailingBytes);
        }
        let payload = bytes
            .get(PACKET_HEADER_SIZE_V1..)
            .ok_or(PacketErrorV1::TruncatedOrTrailingBytes)?;
        let mut control_points = Vec::with_capacity(point_count);
        for chunk in payload.chunks_exact(POINT_WIRE_BYTES_V1) {
            let x = read_f64_le(chunk, 0)?;
            let y = read_f64_le(chunk, 8)?;
            let z = read_f64_le(chunk, 16)?;
            control_points.push([x, y, z]);
        }
        let packet = Self {
            version,
            header_size,
            total_size,
            family_id,
            op_id,
            reserved,
            construction,
            requested_degree,
            effective_degree,
            document_tolerance,
            document_id,
            document_revision,
            session_id,
            request_id,
            effect_id,
            control_points,
        };
        packet.validate()?;
        Ok(packet)
    }
}

fn packet_total_size(point_count: usize) -> Result<u32, PacketErrorV1> {
    if point_count > MAX_CONTROL_POINTS_V1 {
        return Err(PacketErrorV1::InvalidBounds(
            "point_count exceeds MAX_CONTROL_POINTS_V1".into(),
        ));
    }
    let payload_bytes = point_count
        .checked_mul(POINT_WIRE_BYTES_V1)
        .ok_or_else(|| PacketErrorV1::InvalidBounds("point payload size overflow".into()))?;
    let total = PACKET_HEADER_SIZE_V1
        .checked_add(payload_bytes)
        .ok_or_else(|| PacketErrorV1::InvalidBounds("packet size overflow".into()))?;
    u32::try_from(total).map_err(|_| PacketErrorV1::InvalidBounds("packet size exceeds u32".into()))
}

fn compute_effective_degree(
    construction: CurveConstructionV1,
    requested_degree: u32,
    point_count: usize,
) -> Result<u32, PacketErrorV1> {
    if requested_degree != 2 && requested_degree != 3 {
        return Err(PacketErrorV1::InvalidDegree(format!(
            "requested_degree must be 2 or 3 (got {requested_degree})"
        )));
    }
    let deg = match construction {
        CurveConstructionV1::Open => {
            if point_count < 2 {
                return Err(PacketErrorV1::InvalidBounds(
                    "open curve requires at least 2 control points".into(),
                ));
            }
            requested_degree.min((point_count - 1) as u32).max(1)
        }
        CurveConstructionV1::PeriodicClosed => {
            if point_count < 3 {
                return Err(PacketErrorV1::InvalidBounds(
                    "periodic closed curve requires at least 3 control points".into(),
                ));
            }
            requested_degree.min(point_count as u32).max(1)
        }
    };
    Ok(deg)
}

fn read_u32_le(buf: &[u8], offset: usize) -> Result<u32, PacketErrorV1> {
    let slice = buf
        .get(offset..offset + 4)
        .ok_or(PacketErrorV1::TruncatedOrTrailingBytes)?;
    let arr: [u8; 4] = slice
        .try_into()
        .map_err(|_| PacketErrorV1::TruncatedOrTrailingBytes)?;
    Ok(u32::from_le_bytes(arr))
}

fn read_u64_le(buf: &[u8], offset: usize) -> Result<u64, PacketErrorV1> {
    let slice = buf
        .get(offset..offset + 8)
        .ok_or(PacketErrorV1::TruncatedOrTrailingBytes)?;
    let arr: [u8; 8] = slice
        .try_into()
        .map_err(|_| PacketErrorV1::TruncatedOrTrailingBytes)?;
    Ok(u64::from_le_bytes(arr))
}

fn read_f64_le(buf: &[u8], offset: usize) -> Result<f64, PacketErrorV1> {
    let slice = buf
        .get(offset..offset + 8)
        .ok_or(PacketErrorV1::TruncatedOrTrailingBytes)?;
    let arr: [u8; 8] = slice
        .try_into()
        .map_err(|_| PacketErrorV1::TruncatedOrTrailingBytes)?;
    Ok(f64::from_le_bytes(arr))
}

fn point_is_finite(p: Point3) -> bool {
    p.iter().all(|v| v.is_finite())
}

fn points_all_coincident(points: &[Point3], tol: f64) -> bool {
    let Some(first) = points.first().copied() else {
        return true;
    };
    points.iter().all(|p| text::dist(*p, first) <= tol)
}

fn cplane_is_valid(cp: &CPlane) -> bool {
    let all = [cp.origin, cp.x, cp.y, cp.z];
    if !all.iter().flatten().all(|v| v.is_finite()) {
        return false;
    }
    let dot = |a: Point3, b: Point3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let norm = |a: Point3| dot(a, a).sqrt();
    let nx = norm(cp.x);
    let ny = norm(cp.y);
    let nz = norm(cp.z);
    if nx <= ZERO_AXIS_EPS || ny <= ZERO_AXIS_EPS || nz <= ZERO_AXIS_EPS {
        return false;
    }
    if (nx - 1.0).abs() > CPLANE_ORTHO_TOL
        || (ny - 1.0).abs() > CPLANE_ORTHO_TOL
        || (nz - 1.0).abs() > CPLANE_ORTHO_TOL
    {
        return false;
    }
    if dot(cp.x, cp.y).abs() > CPLANE_ORTHO_TOL
        || dot(cp.x, cp.z).abs() > CPLANE_ORTHO_TOL
        || dot(cp.y, cp.z).abs() > CPLANE_ORTHO_TOL
    {
        return false;
    }
    let cross_xy = [
        cp.x[1] * cp.y[2] - cp.x[2] * cp.y[1],
        cp.x[2] * cp.y[0] - cp.x[0] * cp.y[2],
        cp.x[0] * cp.y[1] - cp.x[1] * cp.y[0],
    ];
    dot(cross_xy, cp.z) >= 1.0 - CPLANE_ORTHO_TOL
}

fn curve_descriptor() -> Arc<Descriptor> {
    static CURVE: OnceLock<Arc<Descriptor>> = OnceLock::new();
    CURVE
        .get_or_init(|| {
            Arc::new(Descriptor {
                name: "Curve".into(),
                steps: Vec::new(),
                variable_points: true,
                options: vec![
                    OptionSpec {
                        name: "Degree".into(),
                        kind: OptionKind::Enum(vec!["2".into(), "3".into()]),
                        default: Some(Value::Text("3".into())),
                    },
                    OptionSpec {
                        name: "Close".into(),
                        kind: OptionKind::Mode,
                        default: None,
                    },
                    OptionSpec {
                        name: "Undo".into(),
                        kind: OptionKind::Mode,
                        default: None,
                    },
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

/// Session-level error mapped directly to C-ABI status codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionErrorV1 {
    Malformed,
    VersionMismatch,
    Capacity,
    Stale,
    Busy,
    Closed,
    Duplicate,
    OutOfOrder,
    Limit,
}

impl SessionErrorV1 {
    /// Convert to the crate's C-ABI status code.
    pub fn status_code(self) -> i32 {
        match self {
            Self::Malformed => MALFORMED,
            Self::VersionMismatch => VERSION_MISMATCH,
            Self::Capacity => CAPACITY,
            Self::Stale => STALE,
            Self::Busy => BUSY,
            Self::Closed => CLOSED,
            Self::Duplicate => DUPLICATE,
            Self::OutOfOrder => OUT_OF_ORDER,
            Self::Limit => LIMIT,
        }
    }

    fn from_status(status: i32) -> Self {
        match status {
            CAPACITY => Self::Capacity,
            VERSION_MISMATCH => Self::VersionMismatch,
            STALE => Self::Stale,
            BUSY => Self::Busy,
            CLOSED => Self::Closed,
            DUPLICATE => Self::Duplicate,
            OUT_OF_ORDER => Self::OutOfOrder,
            LIMIT => Self::Limit,
            _ => Self::Malformed,
        }
    }
}

enum StagedDelta {
    None,
    Cancel,
    FailNeedTwo,
    PushPoint(Point3),
    PopPoint,
    UpdateProtocol(Protocol, u32),
    EmitEffect(PendingEffectV1, u64),
}

/// Initial session configuration supplied by the caller at `Session::begin`.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionConfigV1 {
    pub schema_version: u32,
    pub session_id: u64,
    pub document_id: ObjectIdV1,
    pub document_revision: u64,
    pub document_tolerance: f64,
    /// Sticky degree from document/session state (`2` or `3`; `0` uses default `3`).
    pub sticky_degree: u32,
    pub cplane: CPlane,
    pub model_unit: String,
}

/// One typed input event supplied to `Session::feed`.
#[derive(Clone, Debug, PartialEq)]
pub enum InputKindV1 {
    Enter,
    Cancel,
    Point {
        point: Point3,
        suspend_autoclose: bool,
    },
    Text {
        text: String,
        suspend_autoclose: bool,
    },
}

/// Envelope for one `Session::feed` step.
#[derive(Clone, Debug, PartialEq)]
pub struct InputRequestV1 {
    pub schema_version: u32,
    pub request_id: u64,
    pub document_revision: u64,
    pub kind: InputKindV1,
    pub cplane: CPlane,
    pub model_unit: String,
}

/// Consumer acknowledgement passed to `Session::resolve`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectOutcomeV1 {
    Applied { revision: u64, display_name: String },
    Failed { revision: u64, reason: String },
    Cancelled { revision: u64 },
}

/// Session transition kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum TransitionV1 {
    Prompt = TRANSITION_PROMPT_V1,
    Effect = TRANSITION_EFFECT_V1,
    Done = TRANSITION_DONE_V1,
    Cancelled = TRANSITION_CANCELLED_V1,
    Failed = TRANSITION_FAILED_V1,
}

/// Immutable reply produced by `Session::begin`, `Session::feed`, or `Session::resolve`.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplyV1 {
    pub request_id: u64,
    pub document_revision: u64,
    pub transition: TransitionV1,
    pub prompt: String,
    pub message: String,
    pub requested_degree: u32,
    pub published_sticky_degree: Option<u32>,
    pub close_exposed: bool,
    pub point_count: usize,
    pub effect: Option<CreateControlCurvePacketV1>,
}

#[derive(Clone, Debug, PartialEq)]
struct PendingEffectV1 {
    request_id: u64,
    effect_id: u64,
    base_revision: u64,
    claimed: bool,
    packet: CreateControlCurvePacketV1,
}

/// Read-only snapshot of an active/closed session.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSnapshotV1 {
    pub point_count: usize,
    pub points: Vec<Point3>,
    pub requested_degree: u32,
    pub sticky_degree: u32,
    pub published_sticky_degree: Option<u32>,
    pub close_exposed: bool,
    pub has_pending_option: bool,
    pub closed: bool,
    pub has_pending_effect: bool,
}

/// Immutable state machine for `Curve` (`create_control_curve_v1`).
#[derive(Clone, Debug)]
pub struct Session {
    session_id: u64,
    document_id: ObjectIdV1,
    document_revision: u64,
    document_tolerance: f64,
    sticky_degree_in: u32,
    published_sticky_degree: Option<u32>,
    requested_degree: u32,
    protocol: Protocol,
    points: Vec<Point3>,
    last_request_id: u64,
    next_effect_id: u64,
    pending_effect: Option<PendingEffectV1>,
    closed: bool,
}

impl Session {
    /// Start a new `Curve` session after validating all config fields.
    pub fn begin(config: SessionConfigV1) -> Result<(Self, ReplyV1), SessionErrorV1> {
        if config.schema_version != SCHEMA_VERSION_V1 {
            return Err(SessionErrorV1::VersionMismatch);
        }
        if config.session_id == 0
            || config.document_id == [0; 16]
            || !config.document_tolerance.is_finite()
            || config.document_tolerance <= 0.0
            || !cplane_is_valid(&config.cplane)
            || config.model_unit.is_empty()
            || config.model_unit.len() > MAX_TEXT_BYTES_V1
            || config.model_unit.contains('\0')
        {
            return Err(SessionErrorV1::Malformed);
        }
        let initial_degree = if config.sticky_degree == 2 { 2 } else { 3 };
        let mut protocol = Protocol::new(curve_descriptor());
        let degree_text = if initial_degree == 2 { "2" } else { "3" };
        protocol.set_option_value("Degree", Value::Text(degree_text.into()));
        let session = Self {
            session_id: config.session_id,
            document_id: config.document_id,
            document_revision: config.document_revision,
            document_tolerance: config.document_tolerance,
            sticky_degree_in: initial_degree,
            published_sticky_degree: None,
            requested_degree: initial_degree,
            protocol,
            points: Vec::new(),
            last_request_id: 0,
            next_effect_id: 0,
            pending_effect: None,
            closed: false,
        };
        let reply = session.prompt_reply(0, String::new());
        Ok((session, reply))
    }

    /// Feed one validated input event without mutating `self`.
    pub fn feed(&self, req: InputRequestV1) -> Result<(Self, ReplyV1), SessionErrorV1> {
        let mut next = self.clone();
        let reply = next.feed_with_delivery(req, |_| Ok(()))?;
        Ok((next, reply))
    }

    /// Feed one validated input event in place, committing state ONLY if `deliver` succeeds.
    ///
    /// Avoids cloning `self.points` on ordinary point/option/undo feeds while preserving
    /// strict atomicity on validation errors or `CAPACITY` delivery retries.
    pub fn feed_with_delivery(
        &mut self,
        req: InputRequestV1,
        deliver: impl FnOnce(&ReplyV1) -> Result<(), i32>,
    ) -> Result<ReplyV1, SessionErrorV1> {
        if req.schema_version != SCHEMA_VERSION_V1 {
            return Err(SessionErrorV1::VersionMismatch);
        }
        if self.closed {
            return Err(SessionErrorV1::Closed);
        }
        if self.pending_effect.is_some() {
            return Err(SessionErrorV1::Busy);
        }
        if req.request_id == 0 {
            return Err(SessionErrorV1::Malformed);
        }
        if req.request_id == self.last_request_id {
            return Err(SessionErrorV1::Duplicate);
        }
        if req.request_id < self.last_request_id {
            return Err(SessionErrorV1::OutOfOrder);
        }
        if req.document_revision < self.document_revision {
            return Err(SessionErrorV1::Stale);
        }
        if !cplane_is_valid(&req.cplane)
            || req.model_unit.is_empty()
            || req.model_unit.len() > MAX_TEXT_BYTES_V1
            || req.model_unit.contains('\0')
        {
            return Err(SessionErrorV1::Malformed);
        }
        match &req.kind {
            InputKindV1::Point { point, .. } => {
                if !point_is_finite(*point) {
                    return Err(SessionErrorV1::Malformed);
                }
            }
            InputKindV1::Text { text, .. } => {
                if text.len() > MAX_TEXT_BYTES_V1 || text.contains('\0') {
                    return Err(SessionErrorV1::Malformed);
                }
            }
            InputKindV1::Enter | InputKindV1::Cancel => {}
        }

        let (reply, delta) = match req.kind {
            InputKindV1::Cancel => (
                ReplyV1 {
                    request_id: req.request_id,
                    document_revision: req.document_revision,
                    transition: TransitionV1::Cancelled,
                    prompt: String::new(),
                    message: MSG_CANCELLED.into(),
                    requested_degree: self.requested_degree,
                    published_sticky_degree: None,
                    close_exposed: false,
                    point_count: self.points.len(),
                    effect: None,
                },
                StagedDelta::Cancel,
            ),
            InputKindV1::Enter => {
                if self.protocol.has_pending_option() {
                    let mut proto = self.protocol.clone();
                    let step = proto.feed_text("", &Context::default());
                    let prompt = self.format_prompt_with(&proto, self.points.len());
                    let reply = self.build_prompt_reply(
                        req.request_id,
                        req.document_revision,
                        prompt,
                        step.message.unwrap_or_default(),
                        self.requested_degree,
                        self.points.len(),
                        self.points.len() >= 3 && !proto.has_pending_option(),
                    );
                    (
                        reply,
                        StagedDelta::UpdateProtocol(proto, self.requested_degree),
                    )
                } else if self.points.len() < 2 {
                    (
                        ReplyV1 {
                            request_id: req.request_id,
                            document_revision: req.document_revision,
                            transition: TransitionV1::Failed,
                            prompt: String::new(),
                            message: MSG_NEED_TWO_POINTS.into(),
                            requested_degree: self.requested_degree,
                            published_sticky_degree: None,
                            close_exposed: false,
                            point_count: self.points.len(),
                            effect: None,
                        },
                        StagedDelta::FailNeedTwo,
                    )
                } else {
                    self.stage_packet(
                        req.request_id,
                        req.document_revision,
                        CurveConstructionV1::Open,
                    )?
                }
            }
            InputKindV1::Point {
                point,
                suspend_autoclose,
            } => self.stage_point(
                req.request_id,
                req.document_revision,
                point,
                suspend_autoclose,
            )?,
            InputKindV1::Text {
                text,
                suspend_autoclose,
            } => {
                let ctx = Context {
                    cplane: req.cplane,
                    model_unit: &req.model_unit,
                    selection: &[],
                };
                self.stage_text(
                    req.request_id,
                    req.document_revision,
                    &text,
                    suspend_autoclose,
                    &ctx,
                )?
            }
        };

        if let Err(status) = deliver(&reply) {
            return Err(SessionErrorV1::from_status(status));
        }

        self.last_request_id = req.request_id;
        self.document_revision = req.document_revision;
        match delta {
            StagedDelta::None => {}
            StagedDelta::Cancel | StagedDelta::FailNeedTwo => {
                self.closed = true;
                self.published_sticky_degree = None;
            }
            StagedDelta::PushPoint(pt) => self.points.push(pt),
            StagedDelta::PopPoint => {
                self.points.pop();
            }
            StagedDelta::UpdateProtocol(proto, deg) => {
                self.protocol = proto;
                self.requested_degree = deg;
            }
            StagedDelta::EmitEffect(pending, next_effect) => {
                self.next_effect_id = next_effect;
                self.pending_effect = Some(pending);
            }
        }
        Ok(reply)
    }

    /// Exclusively claim the pending packet for consumer execution without resolving it.
    pub fn claim_packet(
        &self,
        request_id: u64,
        effect_id: u64,
        document_revision: u64,
    ) -> Result<(Self, CreateControlCurvePacketV1), SessionErrorV1> {
        if self.closed {
            return Err(SessionErrorV1::Closed);
        }
        let Some(pending) = self.pending_effect.as_ref() else {
            return Err(SessionErrorV1::Stale);
        };
        if pending.request_id != request_id || pending.effect_id != effect_id {
            return Err(SessionErrorV1::Stale);
        }
        if pending.claimed {
            return Err(SessionErrorV1::Duplicate);
        }
        if pending.base_revision != document_revision {
            return Err(SessionErrorV1::Stale);
        }
        let mut next = self.clone();
        if let Some(p) = next.pending_effect.as_mut() {
            p.claimed = true;
        }
        Ok((next, pending.packet.clone()))
    }

    /// Non-mutating read of the pending packet (for capacity-safe FFI serialization retry).
    pub fn pending_packet(
        &self,
        request_id: u64,
        effect_id: u64,
    ) -> Result<&CreateControlCurvePacketV1, SessionErrorV1> {
        if self.closed {
            return Err(SessionErrorV1::Closed);
        }
        let Some(pending) = self.pending_effect.as_ref() else {
            return Err(SessionErrorV1::Stale);
        };
        if pending.request_id != request_id || pending.effect_id != effect_id {
            return Err(SessionErrorV1::Stale);
        }
        Ok(&pending.packet)
    }

    /// Resolve a pending effect with `Applied`, `Failed`, or `Cancelled`.
    ///
    /// Sticky degree is published ONLY on `Outcome::Applied`.
    pub fn resolve(
        &self,
        request_id: u64,
        effect_id: u64,
        outcome: EffectOutcomeV1,
    ) -> Result<(Self, ReplyV1), SessionErrorV1> {
        if self.closed {
            return Err(SessionErrorV1::Closed);
        }
        let Some(pending) = self.pending_effect.as_ref() else {
            return Err(SessionErrorV1::Stale);
        };
        if pending.request_id != request_id || pending.effect_id != effect_id {
            return Err(SessionErrorV1::Stale);
        }
        match outcome {
            EffectOutcomeV1::Applied {
                revision,
                display_name,
            } => {
                if !pending.claimed {
                    return Err(SessionErrorV1::OutOfOrder);
                }
                if revision <= pending.base_revision
                    || display_name.is_empty()
                    || display_name.len() > MAX_TEXT_BYTES_V1
                    || display_name.contains('\0')
                {
                    return Err(SessionErrorV1::Malformed);
                }
                let mut next = self.clone();
                next.pending_effect = None;
                next.closed = true;
                next.document_revision = revision;
                next.published_sticky_degree = Some(next.requested_degree);
                let reply = next.terminal_reply(
                    request_id,
                    TransitionV1::Done,
                    format!("Created {display_name}"),
                );
                Ok((next, reply))
            }
            EffectOutcomeV1::Failed { revision, reason } => {
                if revision < pending.base_revision
                    || reason.is_empty()
                    || reason.len() > MAX_TEXT_BYTES_V1
                    || reason.contains('\0')
                {
                    return Err(SessionErrorV1::Malformed);
                }
                let mut next = self.clone();
                next.pending_effect = None;
                next.closed = true;
                next.document_revision = revision;
                next.published_sticky_degree = None;
                let reply = next.terminal_reply(request_id, TransitionV1::Failed, reason);
                Ok((next, reply))
            }
            EffectOutcomeV1::Cancelled { revision } => {
                if revision < pending.base_revision {
                    return Err(SessionErrorV1::Malformed);
                }
                let mut next = self.clone();
                next.pending_effect = None;
                next.closed = true;
                next.document_revision = revision;
                next.published_sticky_degree = None;
                let reply =
                    next.terminal_reply(request_id, TransitionV1::Cancelled, MSG_CANCELLED.into());
                Ok((next, reply))
            }
        }
    }

    /// Return a read-only snapshot of session state.
    pub fn snapshot(&self) -> SessionSnapshotV1 {
        SessionSnapshotV1 {
            point_count: self.points.len(),
            points: self.points.clone(),
            requested_degree: self.requested_degree,
            sticky_degree: self.sticky_degree_in,
            published_sticky_degree: self.published_sticky_degree,
            close_exposed: self.close_exposed(),
            has_pending_option: self.protocol.has_pending_option(),
            closed: self.closed,
            has_pending_effect: self.pending_effect.is_some(),
        }
    }

    /// Whether `Close` is currently exposed in the prompt (`>= 3` points, active prompt, no pending option).
    pub fn close_exposed(&self) -> bool {
        !self.closed
            && self.pending_effect.is_none()
            && self.points.len() >= 3
            && !self.protocol.has_pending_option()
    }

    /// Current assembled command-line prompt (empty when closed or awaiting effect resolution).
    pub fn current_prompt(&self) -> String {
        if self.closed || self.pending_effect.is_some() {
            return String::new();
        }
        self.format_prompt_with(&self.protocol, self.points.len())
    }

    fn format_prompt_with(&self, protocol: &Protocol, point_count: usize) -> String {
        let n = point_count + 1;
        let base = if n == 1 {
            "Start of curve:"
        } else if n == 2 {
            "Next point:"
        } else {
            "Next point. Press Enter when done:"
        };
        let shown: &[usize] = if point_count >= 3 {
            &[0, 1, 2]
        } else {
            &[0, 2]
        };
        protocol.prompt_with_base_and_options(Some(base), Some(shown))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_prompt_reply(
        &self,
        request_id: u64,
        document_revision: u64,
        prompt: String,
        message: String,
        requested_degree: u32,
        point_count: usize,
        close_exposed: bool,
    ) -> ReplyV1 {
        ReplyV1 {
            request_id,
            document_revision,
            transition: TransitionV1::Prompt,
            prompt,
            message,
            requested_degree,
            published_sticky_degree: None,
            close_exposed,
            point_count,
            effect: None,
        }
    }

    fn stage_point(
        &self,
        request_id: u64,
        document_revision: u64,
        point: Point3,
        suspend_autoclose: bool,
    ) -> Result<(ReplyV1, StagedDelta), SessionErrorV1> {
        if self.protocol.has_pending_option() {
            let reply = self.build_prompt_reply(
                request_id,
                document_revision,
                self.current_prompt(),
                "Degree must be 2 or 3".into(),
                self.requested_degree,
                self.points.len(),
                false,
            );
            return Ok((reply, StagedDelta::None));
        }
        if !suspend_autoclose && self.points.len() >= 3 {
            if let Some(first) = self.points.first().copied() {
                if text::dist(point, first) <= self.document_tolerance {
                    return self.stage_periodic_close(request_id, document_revision);
                }
            }
        }
        if self.points.len() >= MAX_CONTROL_POINTS_V1 {
            return Err(SessionErrorV1::Limit);
        }
        let next_count = self.points.len() + 1;
        let prompt = self.format_prompt_with(&self.protocol, next_count);
        let reply = self.build_prompt_reply(
            request_id,
            document_revision,
            prompt,
            String::new(),
            self.requested_degree,
            next_count,
            next_count >= 3,
        );
        Ok((reply, StagedDelta::PushPoint(point)))
    }

    fn stage_periodic_close(
        &self,
        request_id: u64,
        document_revision: u64,
    ) -> Result<(ReplyV1, StagedDelta), SessionErrorV1> {
        if self.points.len() < 3 {
            let reply = self.build_prompt_reply(
                request_id,
                document_revision,
                self.current_prompt(),
                MSG_CLOSE_NEEDS_THREE.into(),
                self.requested_degree,
                self.points.len(),
                false,
            );
            return Ok((reply, StagedDelta::None));
        }
        if points_all_coincident(&self.points, self.document_tolerance) {
            let reply = self.build_prompt_reply(
                request_id,
                document_revision,
                self.current_prompt(),
                "Curve: periodic closed curve control points must not all coincide".into(),
                self.requested_degree,
                self.points.len(),
                self.close_exposed(),
            );
            return Ok((reply, StagedDelta::None));
        }
        self.stage_packet(
            request_id,
            document_revision,
            CurveConstructionV1::PeriodicClosed,
        )
    }

    fn stage_text(
        &self,
        request_id: u64,
        document_revision: u64,
        raw: &str,
        suspend_autoclose: bool,
        ctx: &Context<'_>,
    ) -> Result<(ReplyV1, StagedDelta), SessionErrorV1> {
        let stripped = crate::protocol::strip(raw);
        if self.protocol.has_pending_option() {
            let mut proto = self.protocol.clone();
            if stripped.is_empty() {
                let step = proto.feed_text("", &Context::default());
                let prompt = self.format_prompt_with(&proto, self.points.len());
                let reply = self.build_prompt_reply(
                    request_id,
                    document_revision,
                    prompt,
                    step.message.unwrap_or_default(),
                    self.requested_degree,
                    self.points.len(),
                    self.points.len() >= 3 && !proto.has_pending_option(),
                );
                return Ok((
                    reply,
                    StagedDelta::UpdateProtocol(proto, self.requested_degree),
                ));
            }
            let (step, _) = proto.feed_text_with_option_event(stripped, ctx);
            let deg = degree_from_protocol(&proto, self.requested_degree);
            let prompt = self.format_prompt_with(&proto, self.points.len());
            let reply = self.build_prompt_reply(
                request_id,
                document_revision,
                prompt,
                step.message.unwrap_or_default(),
                deg,
                self.points.len(),
                self.points.len() >= 3 && !proto.has_pending_option(),
            );
            return Ok((reply, StagedDelta::UpdateProtocol(proto, deg)));
        }
        if stripped.is_empty() {
            if self.points.len() < 2 {
                let reply = ReplyV1 {
                    request_id,
                    document_revision,
                    transition: TransitionV1::Failed,
                    prompt: String::new(),
                    message: MSG_NEED_TWO_POINTS.into(),
                    requested_degree: self.requested_degree,
                    published_sticky_degree: None,
                    close_exposed: false,
                    point_count: self.points.len(),
                    effect: None,
                };
                return Ok((reply, StagedDelta::FailNeedTwo));
            }
            return self.stage_packet(request_id, document_revision, CurveConstructionV1::Open);
        }

        if let Some(staged) = self.stage_option_text(request_id, document_revision, stripped)? {
            return Ok(staged);
        }

        match text::parse_point(
            stripped,
            &ctx.cplane,
            self.points.last().copied(),
            ctx.model_unit,
        ) {
            Ok(point) => {
                if !point_is_finite(point) {
                    return Err(SessionErrorV1::Malformed);
                }
                self.stage_point(request_id, document_revision, point, suspend_autoclose)
            }
            Err(err_msg) => {
                let reply = self.build_prompt_reply(
                    request_id,
                    document_revision,
                    self.current_prompt(),
                    err_msg,
                    self.requested_degree,
                    self.points.len(),
                    self.close_exposed(),
                );
                Ok((reply, StagedDelta::None))
            }
        }
    }

    fn stage_option_text(
        &self,
        request_id: u64,
        document_revision: u64,
        stripped: &str,
    ) -> Result<Option<(ReplyV1, StagedDelta)>, SessionErrorV1> {
        let hit = self.match_visible_or_exact_close(stripped);
        match hit {
            OptionHit::None => Ok(None),
            OptionHit::Message(msg) => {
                let reply = self.build_prompt_reply(
                    request_id,
                    document_revision,
                    self.current_prompt(),
                    msg,
                    self.requested_degree,
                    self.points.len(),
                    self.close_exposed(),
                );
                Ok(Some((reply, StagedDelta::None)))
            }
            OptionHit::NeedsValue(_) => {
                let mut proto = self.protocol.clone();
                let (step, _) = proto.apply_option(hit);
                let prompt = self.format_prompt_with(&proto, self.points.len());
                let reply = self.build_prompt_reply(
                    request_id,
                    document_revision,
                    prompt,
                    step.message.unwrap_or_default(),
                    self.requested_degree,
                    self.points.len(),
                    false,
                );
                Ok(Some((
                    reply,
                    StagedDelta::UpdateProtocol(proto, self.requested_degree),
                )))
            }
            OptionHit::Set(_, _) => {
                let mut proto = self.protocol.clone();
                let (step, _) = proto.apply_option(hit);
                let deg = degree_from_protocol(&proto, self.requested_degree);
                let prompt = self.format_prompt_with(&proto, self.points.len());
                let reply = self.build_prompt_reply(
                    request_id,
                    document_revision,
                    prompt,
                    step.message.unwrap_or_default(),
                    deg,
                    self.points.len(),
                    self.points.len() >= 3 && !proto.has_pending_option(),
                );
                Ok(Some((reply, StagedDelta::UpdateProtocol(proto, deg))))
            }
            OptionHit::Branch(idx) => {
                let opt_name = self
                    .protocol
                    .option_spec(idx)
                    .map(|o| o.name.as_str())
                    .unwrap_or("");
                match opt_name {
                    "Undo" => {
                        if let Some(next_count) = self.points.len().checked_sub(1) {
                            let msg = format!("Curve: removed the last point ({next_count} left)");
                            let prompt = self.format_prompt_with(&self.protocol, next_count);
                            let reply = self.build_prompt_reply(
                                request_id,
                                document_revision,
                                prompt,
                                msg,
                                self.requested_degree,
                                next_count,
                                next_count >= 3,
                            );
                            Ok(Some((reply, StagedDelta::PopPoint)))
                        } else {
                            let reply = self.build_prompt_reply(
                                request_id,
                                document_revision,
                                self.current_prompt(),
                                MSG_NO_POINT_TO_UNDO.to_owned(),
                                self.requested_degree,
                                0,
                                false,
                            );
                            Ok(Some((reply, StagedDelta::None)))
                        }
                    }
                    "Close" => Ok(Some(
                        self.stage_periodic_close(request_id, document_revision)?,
                    )),
                    other => {
                        let reply = self.build_prompt_reply(
                            request_id,
                            document_revision,
                            self.current_prompt(),
                            format!("Curve: the {other} option is not implemented yet"),
                            self.requested_degree,
                            self.points.len(),
                            self.close_exposed(),
                        );
                        Ok(Some((reply, StagedDelta::None)))
                    }
                }
            }
        }
    }

    fn match_visible_or_exact_close(&self, stripped: &str) -> OptionHit {
        if self.points.len() < 3 {
            if stripped.eq_ignore_ascii_case("close") {
                return OptionHit::Branch(1);
            }
            let name_part = crate::protocol::strip(stripped.split('=').next().unwrap_or(stripped));
            if !name_part.is_empty() && "close".starts_with(&name_part.to_ascii_lowercase()) {
                // Hidden Close cannot be matched by abbreviation (e.g. "C" or "C=1") before 3 picks.
                return OptionHit::None;
            }
        }
        self.protocol.match_option(stripped)
    }

    fn stage_packet(
        &self,
        request_id: u64,
        document_revision: u64,
        construction: CurveConstructionV1,
    ) -> Result<(ReplyV1, StagedDelta), SessionErrorV1> {
        let Some(next_effect) = self.next_effect_id.checked_add(1) else {
            return Err(SessionErrorV1::Limit);
        };
        let packet = CreateControlCurvePacketV1::build(
            construction,
            self.requested_degree,
            self.document_tolerance,
            self.document_id,
            document_revision,
            self.session_id,
            request_id,
            next_effect,
            self.points.clone(),
        )
        .map_err(|_| SessionErrorV1::Malformed)?;
        let reply = ReplyV1 {
            request_id,
            document_revision,
            transition: TransitionV1::Effect,
            prompt: String::new(),
            message: String::new(),
            requested_degree: packet.requested_degree,
            published_sticky_degree: None,
            close_exposed: false,
            point_count: packet.control_points.len(),
            effect: Some(packet.clone()),
        };
        let pending = PendingEffectV1 {
            request_id,
            effect_id: packet.effect_id,
            base_revision: document_revision,
            claimed: false,
            packet,
        };
        Ok((reply, StagedDelta::EmitEffect(pending, next_effect)))
    }

    fn prompt_reply(&self, request_id: u64, message: String) -> ReplyV1 {
        ReplyV1 {
            request_id,
            document_revision: self.document_revision,
            transition: TransitionV1::Prompt,
            prompt: self.current_prompt(),
            message,
            requested_degree: self.requested_degree,
            published_sticky_degree: None,
            close_exposed: self.close_exposed(),
            point_count: self.points.len(),
            effect: None,
        }
    }

    fn terminal_reply(
        &self,
        request_id: u64,
        transition: TransitionV1,
        message: String,
    ) -> ReplyV1 {
        ReplyV1 {
            request_id,
            document_revision: self.document_revision,
            transition,
            prompt: String::new(),
            message,
            requested_degree: self.requested_degree,
            published_sticky_degree: self.published_sticky_degree,
            close_exposed: false,
            point_count: self.points.len(),
            effect: None,
        }
    }
}

fn degree_from_protocol(protocol: &Protocol, fallback: u32) -> u32 {
    match protocol.option_value("Degree") {
        Some(Value::Text(t)) if t == "2" => 2,
        Some(Value::Text(t)) if t == "3" => 3,
        _ => fallback,
    }
}

// ============================================================================
// Exact NURBS Construction, Cox-de Boor Evaluation & Transactional Consumer
// ============================================================================

/// Exact NURBS recipe matching `bridge.make_polyline` / `_make_periodic_curve`.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactCurveRecipeV1 {
    pub construction: CurveConstructionV1,
    pub requested_degree: u32,
    pub effective_degree: u32,
    pub unique_control_points: Vec<Point3>,
    pub document_tolerance: f64,
}

/// Exact non-rational NURBS curve representation (open clamped or periodic uniform).
#[derive(Clone, Debug, PartialEq)]
pub struct ExactNurbsCurveV1 {
    pub degree: u32,
    pub is_closed: bool,
    pub is_periodic: bool,
    pub control_points: Vec<Point3>,
    /// Full standard knot vector of length `control_points.len() + degree + 1`.
    pub knots: Vec<f64>,
    pub domain: (f64, f64),
}

impl ExactNurbsCurveV1 {
    /// Evaluate the exact B-spline point at parameter `u` via Cox-de Boor recursion.
    pub fn evaluate(&self, u: f64) -> Option<Point3> {
        let p = self.degree as usize;
        let n = self.control_points.len();
        if n < p + 1 || self.knots.len() != n + p + 1 || !u.is_finite() {
            return None;
        }
        let (u_min, u_max) = self.domain;
        if !u_min.is_finite() || !u_max.is_finite() || u_min > u_max {
            return None;
        }
        let u_clamped = u.clamp(u_min, u_max);
        let span = find_knot_span(n - 1, p, u_clamped, &self.knots)?;

        let mut d = Vec::with_capacity(p + 1);
        for j in 0..=p {
            let pt = self.control_points.get(span - p + j).copied()?;
            d.push(pt);
        }
        for r in 1..=p {
            for j in (r..=p).rev() {
                let left = *self.knots.get(span + j - p)?;
                let right = *self.knots.get(span + 1 + j - r)?;
                let denom = right - left;
                let alpha = if denom.abs() <= 1e-15 {
                    0.0
                } else {
                    (u_clamped - left) / denom
                };
                let prev = d.get(j - 1).copied()?;
                let curr = d.get(j).copied()?;
                let next_pt = [
                    (1.0 - alpha) * prev[0] + alpha * curr[0],
                    (1.0 - alpha) * prev[1] + alpha * curr[1],
                    (1.0 - alpha) * prev[2] + alpha * curr[2],
                ];
                if let Some(slot) = d.get_mut(j) {
                    *slot = next_pt;
                }
            }
        }
        d.get(p).copied()
    }
}

fn find_knot_span(n_last: usize, degree: usize, u: f64, knots: &[f64]) -> Option<usize> {
    let u_end = *knots.get(n_last + 1)?;
    if u >= u_end {
        // Return the last non-degenerate span ending at u_end.
        let mut s = n_last;
        while s > degree {
            let k_s = *knots.get(s)?;
            if k_s < u_end {
                return Some(s);
            }
            s -= 1;
        }
        return Some(degree);
    }
    let u_start = *knots.get(degree)?;
    if u <= u_start {
        return Some(degree);
    }
    let mut low = degree;
    let mut high = n_last + 1;
    let mut mid = (low + high) / 2;
    while mid > degree || mid < n_last {
        let k_mid = *knots.get(mid)?;
        let k_next = *knots.get(mid + 1)?;
        if u >= k_mid && u < k_next {
            return Some(mid);
        }
        if u < k_mid {
            high = mid;
        } else {
            low = mid;
        }
        let next_mid = (low + high) / 2;
        if next_mid == mid {
            break;
        }
        mid = next_mid;
    }
    Some(mid)
}

/// Build the exact NURBS curve and recipe from a validated `create_control_curve_v1` packet.
///
/// Reuses the exact `bridge.make_polyline` / `_make_periodic_curve` control/knot layout:
/// - `Open`: clamped uniform knots over `[0.0, 1.0]` with `effective_degree = min(req, n - 1)`.
/// - `PeriodicClosed`: wrapped `pts + pts[..deg]` control net with uniform unclamped knots
///   `0..=(n + 2*deg)` and active domain `[deg, n + deg]`.
pub fn build_exact_control_curve(
    packet: &CreateControlCurvePacketV1,
) -> Result<(ExactNurbsCurveV1, ExactCurveRecipeV1), PacketErrorV1> {
    packet.validate()?;
    let deg = packet.effective_degree as usize;
    let pts = &packet.control_points;
    let n = pts.len();
    let (control_points, knots, domain, is_periodic) = match packet.construction {
        CurveConstructionV1::Open => {
            let span_count = n.saturating_sub(deg);
            let mut knots = Vec::with_capacity(n + deg + 1);
            knots.extend(std::iter::repeat_n(0.0, deg + 1));
            for i in 1..span_count {
                knots.push(i as f64 / span_count as f64);
            }
            knots.extend(std::iter::repeat_n(1.0, deg + 1));
            (pts.clone(), knots, (0.0, 1.0), false)
        }
        CurveConstructionV1::PeriodicClosed => {
            // Wrapped control net + uniform unclamped knot vector -> periodic C^(deg-1) seam.
            let mut ctrl = Vec::with_capacity(n + deg);
            ctrl.extend_from_slice(pts);
            let wrap = pts.get(..deg).ok_or_else(|| {
                PacketErrorV1::InvalidBounds("insufficient periodic points".into())
            })?;
            ctrl.extend_from_slice(wrap);
            let full_knots_len = ctrl.len() + deg + 1;
            let mut knots = Vec::with_capacity(full_knots_len);
            for i in 0..full_knots_len {
                knots.push(i as f64);
            }
            let domain = (deg as f64, (n + deg) as f64);
            (ctrl, knots, domain, true)
        }
    };
    let mut curve = ExactNurbsCurveV1 {
        degree: packet.effective_degree,
        is_closed: is_periodic,
        is_periodic,
        control_points,
        knots,
        domain,
    };
    if !is_periodic {
        // Clamped curves are geometrically closed (though nonperiodic) when their endpoints
        // coincide and the curve is nonconstant.
        let nonconstant = !points_all_coincident(&curve.control_points, GEOMETRIC_CLOSED_EPS);
        let closed_endpoints = matches!(
            (curve.evaluate(curve.domain.0), curve.evaluate(curve.domain.1)),
            (Some(start), Some(end)) if text::dist(start, end) <= GEOMETRIC_CLOSED_EPS
        );
        curve.is_closed = nonconstant && closed_endpoints;
    }
    let recipe = ExactCurveRecipeV1 {
        construction: packet.construction,
        requested_degree: packet.requested_degree,
        effective_degree: packet.effective_degree,
        unique_control_points: pts.clone(),
        document_tolerance: packet.document_tolerance,
    };
    Ok((curve, recipe))
}

/// Errors returned by the exact document consumer boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsumerErrorV1 {
    MissingCapability(String),
    StaleRevision { expected: u64, got: u64 },
    DocumentMismatch,
    StaleOperandRef(String),
    InvalidPacket(String),
    PublicationFailed(String),
    NothingToUndo,
    NothingToRedo,
}

/// Exact document object stored by the consumer.
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentObjectV1 {
    pub id: ObjectIdV1,
    pub display_name: String,
    pub revision: u64,
    pub layer_id: ObjectIdV1,
    pub group_ids: Vec<ObjectIdV1>,
    pub attributes: Vec<(String, String)>,
    pub bindings: Vec<ObjectIdV1>,
    pub geometry: ExactNurbsCurveV1,
    pub recipe: ExactCurveRecipeV1,
}

#[derive(Clone, Debug, PartialEq)]
struct UndoRecordV1 {
    label: String,
    object: DocumentObjectV1,
    before_sticky_degree: u32,
    after_sticky_degree: u32,
}

/// Result summary returned on consumer apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyResultV1 {
    pub object_id: ObjectIdV1,
    pub display_name: String,
    pub new_revision: u64,
    pub published_sticky_degree: u32,
}

/// Offline transactional exact-document consumer for `create_control_curve_v1`.
///
/// Models the host's single document Undo/Redo history, stable IDs, layers,
/// groups, attributes, bindings, recipes, and preflight atomic rollback without
/// touching unrelated observer edits.
#[derive(Clone, Debug)]
pub struct ExactDocumentConsumerV1 {
    pub document_id: ObjectIdV1,
    pub revision: u64,
    pub sticky_curve_degree: u32,
    next_seq: u64,
    pub objects: Vec<DocumentObjectV1>,
    undo_stack: Vec<UndoRecordV1>,
    redo_stack: Vec<UndoRecordV1>,
    pub observer_edits: Vec<String>,
}

impl ExactDocumentConsumerV1 {
    /// Create a new empty exact document store.
    pub fn new(document_id: ObjectIdV1, initial_revision: u64) -> Self {
        Self {
            document_id,
            revision: initial_revision,
            sticky_curve_degree: 3,
            next_seq: 1,
            objects: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            observer_edits: Vec::new(),
        }
    }

    /// Record an unrelated observer edit (must survive rollback of a failed curve action).
    pub fn record_observer_edit(&mut self, note: impl Into<String>) {
        self.observer_edits.push(note.into());
    }

    /// Revalidate a stable object ID + revision against the live document (never re-resolves stale names).
    pub fn revalidate_object(
        &self,
        id: ObjectIdV1,
        expected_revision: u64,
    ) -> Result<&DocumentObjectV1, ConsumerErrorV1> {
        let Some(obj) = self.objects.iter().find(|o| o.id == id) else {
            return Err(ConsumerErrorV1::StaleOperandRef(
                "operand ID no longer exists in document".into(),
            ));
        };
        if obj.revision != expected_revision {
            return Err(ConsumerErrorV1::StaleOperandRef(format!(
                "operand revision {} != expected {expected_revision}",
                obj.revision
            )));
        }
        Ok(obj)
    }

    /// Preflight and atomically apply a claimed `CreateControlCurvePacketV1`.
    ///
    /// - Refuses missing capabilities by name with zero partial changes.
    /// - Refuses stale revisions or document mismatches before any allocation.
    /// - On `simulate_final_error`, rolls back only this action's allocations and
    ///   undo entry while preserving `observer_edits` and prior document state.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_packet(
        &mut self,
        packet: &CreateControlCurvePacketV1,
        layer_id: ObjectIdV1,
        group_ids: Vec<ObjectIdV1>,
        attributes: Vec<(String, String)>,
        bindings: Vec<ObjectIdV1>,
        capabilities: u32,
        simulate_final_error: bool,
    ) -> Result<ApplyResultV1, ConsumerErrorV1> {
        if packet.document_id != self.document_id {
            return Err(ConsumerErrorV1::DocumentMismatch);
        }
        if packet.document_revision != self.revision {
            return Err(ConsumerErrorV1::StaleRevision {
                expected: self.revision,
                got: packet.document_revision,
            });
        }
        if capabilities & CAPABILITY_EXACT_CONTROL_CURVE_V1 == 0 {
            return Err(ConsumerErrorV1::MissingCapability(
                "Curve: exact control-point curve capability is not implemented yet".into(),
            ));
        }
        if packet.construction == CurveConstructionV1::PeriodicClosed
            && capabilities & CAPABILITY_EXACT_PERIODIC_CURVE_V1 == 0
        {
            return Err(ConsumerErrorV1::MissingCapability(
                "Curve: exact periodic closed curve capability is not implemented yet".into(),
            ));
        }
        packet
            .validate()
            .map_err(|e| ConsumerErrorV1::InvalidPacket(format!("{e:?}")))?;
        let (geometry, recipe) = build_exact_control_curve(packet)
            .map_err(|e| ConsumerErrorV1::InvalidPacket(format!("{e:?}")))?;

        let Some(new_revision) = self.revision.checked_add(1) else {
            return Err(ConsumerErrorV1::InvalidPacket(
                "document revision exhausted".into(),
            ));
        };
        let Some(next_seq) = self.next_seq.checked_add(1) else {
            return Err(ConsumerErrorV1::InvalidPacket(
                "object ID sequence exhausted".into(),
            ));
        };

        let seq = self.next_seq;
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&seq.to_le_bytes());
        id[8..16].copy_from_slice(&packet.effect_id.to_le_bytes());
        let display_name = format!("Curve{seq}");

        let obj = DocumentObjectV1 {
            id,
            display_name: display_name.clone(),
            revision: new_revision,
            layer_id,
            group_ids,
            attributes,
            bindings,
            geometry,
            recipe,
        };

        if simulate_final_error {
            // Preflight failure before commit: no object, ID sequence, revision, sticky degree,
            // redo stack, or unrelated observer edits are touched.
            return Err(ConsumerErrorV1::PublicationFailed(
                "simulated final publication error; rolled back action allocations".into(),
            ));
        }

        let before_sticky = self.sticky_curve_degree;
        self.next_seq = next_seq;
        self.objects.push(obj.clone());
        self.revision = new_revision;
        self.sticky_curve_degree = packet.requested_degree;
        self.redo_stack.clear();

        self.undo_stack.push(UndoRecordV1 {
            label: "Curve".into(),
            object: obj,
            before_sticky_degree: before_sticky,
            after_sticky_degree: self.sticky_curve_degree,
        });

        Ok(ApplyResultV1 {
            object_id: id,
            display_name,
            new_revision,
            published_sticky_degree: self.sticky_curve_degree,
        })
    }

    /// Number of document undo records.
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of document redo records.
    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    /// Undo the latest committed document action, restoring exact geometry, IDs, and metadata
    /// while monotonically advancing the live document revision and keeping `next_seq` monotonic.
    pub fn undo(&mut self) -> Result<String, ConsumerErrorV1> {
        let Some(new_revision) = self.revision.checked_add(1) else {
            return Err(ConsumerErrorV1::InvalidPacket(
                "document revision exhausted".into(),
            ));
        };
        let Some(rec) = self.undo_stack.pop() else {
            return Err(ConsumerErrorV1::NothingToUndo);
        };
        self.objects.retain(|o| o.id != rec.object.id);
        self.revision = new_revision;
        self.sticky_curve_degree = rec.before_sticky_degree;
        let label = rec.label.clone();
        self.redo_stack.push(rec);
        Ok(label)
    }

    /// Redo the latest undone action, restoring the exact same result ID, geometry, and metadata
    /// while monotonically advancing the live document revision.
    pub fn redo(&mut self) -> Result<String, ConsumerErrorV1> {
        let Some(new_revision) = self.revision.checked_add(1) else {
            return Err(ConsumerErrorV1::InvalidPacket(
                "document revision exhausted".into(),
            ));
        };
        let Some(rec) = self.redo_stack.pop() else {
            return Err(ConsumerErrorV1::NothingToRedo);
        };
        self.objects.push(rec.object.clone());
        self.revision = new_revision;
        self.sticky_curve_degree = rec.after_sticky_degree;
        let label = rec.label.clone();
        self.undo_stack.push(rec);
        Ok(label)
    }
}

// ============================================================================
// C-ABI FFI Layer (Strict Null / Alignment / Overlap / MaybeUninit Soundness)
// ============================================================================

/// Generation-checked session handle.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct CurveSessionHandleV1 {
    pub slot: u32,
    pub generation: u32,
}

/// C-ABI initial configuration for `nc_curve_v1_session_create`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CurveSessionConfigV1 {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub sticky_degree: u32,
    pub document_revision: u64,
    pub document_tolerance: f64,
    pub document_id: [u8; 16],
    pub cplane_origin: [f64; 3],
    pub cplane_xaxis: [f64; 3],
    pub cplane_yaxis: [f64; 3],
    pub cplane_zaxis: [f64; 3],
    pub model_unit: *const u8,
    pub model_unit_len: usize,
}

/// C-ABI input record for `nc_curve_v1_session_feed`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CurveInputRecordV1 {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub document_revision: u64,
    pub kind: u32,
    pub flags: u32,
    pub point: [f64; 3],
    pub text: *const u8,
    pub text_len: usize,
    pub cplane_origin: [f64; 3],
    pub cplane_xaxis: [f64; 3],
    pub cplane_yaxis: [f64; 3],
    pub cplane_zaxis: [f64; 3],
    pub model_unit: *const u8,
    pub model_unit_len: usize,
}

/// C-ABI reply record. Caller initializes `version`, `size`, `reserved`, and
/// buffer pointers/capacities; all output fields may be `MaybeUninit`.
///
/// Reply strings (`prompt` and `message`, including `"Created {display_name}"`
/// and parser messages) are NOT capped at `MAX_TEXT_BYTES_V1`; callers must size
/// buffers using `prompt_len` / `message_len` reported on `CAPACITY`.
#[repr(C)]
pub struct CurveReplyV1 {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub transition: u32,
    pub request: u64,
    pub document_revision: u64,
    pub construction: u32,
    pub requested_degree: u32,
    pub effective_degree: u32,
    pub published_sticky_degree: u32,
    pub close_exposed: u32,
    pub point_count: u32,
    pub effect: u64,
    pub effect_revision: u64,
    pub document_tolerance: f64,
    pub prompt: *mut u8,
    pub prompt_capacity: usize,
    pub prompt_len: usize,
    pub message: *mut u8,
    pub message_capacity: usize,
    pub message_len: usize,
}

/// C-ABI packet claim record. Caller initializes `version`, `size`, `reserved`,
/// `request`, `effect`, `document_revision`, `points`, and `points_capacity`.
#[repr(C)]
pub struct CurvePacketClaimV1 {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub family_id: u32,
    pub request: u64,
    pub effect: u64,
    pub document_revision: u64,
    pub effect_revision: u64,
    pub op_id: u32,
    pub construction: u32,
    pub requested_degree: u32,
    pub effective_degree: u32,
    pub point_count: u32,
    pub reserved_out: u32,
    pub document_tolerance: f64,
    pub document_id: [u8; 16],
    pub points: *mut [f64; 3],
    pub points_capacity: usize,
}

/// C-ABI effect resolution input for `nc_curve_v1_session_resolve`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CurveEffectResultV1 {
    pub version: u32,
    pub size: u32,
    pub request: u64,
    pub effect: u64,
    pub document_revision: u64,
    pub outcome: u32,
    pub reserved: u32,
    pub text: *const u8,
    pub text_len: usize,
}

/// C-ABI read-only snapshot record for `nc_curve_v1_session_state`.
#[repr(C)]
pub struct CurveSessionSnapshotV1 {
    pub version: u32,
    pub size: u32,
    pub reserved: u32,
    pub point_count: u32,
    pub requested_degree: u32,
    pub sticky_degree: u32,
    pub published_sticky_degree: u32,
    pub close_exposed: u32,
    pub pending_option: u32,
    pub closed: u32,
    pub has_pending_effect: u32,
    pub reserved_out: u32,
    pub points: *mut [f64; 3],
    pub points_capacity: usize,
}

#[derive(Clone, Copy)]
struct ByteRange {
    start: usize,
    len: usize,
}

impl ByteRange {
    fn overlaps(self, other: Self) -> bool {
        if self.len == 0 || other.len == 0 {
            return false;
        }
        let self_end = self.start.saturating_add(self.len);
        let other_end = other.start.saturating_add(other.len);
        self.start < other_end && other.start < self_end
    }
}

fn span_range<T>(
    ptr: *const T,
    count: usize,
    allow_null_when_empty: bool,
) -> Result<ByteRange, i32> {
    if count == 0 {
        if ptr.is_null() {
            return if allow_null_when_empty {
                Ok(ByteRange { start: 0, len: 0 })
            } else {
                Err(MALFORMED)
            };
        }
        if !(ptr as usize).is_multiple_of(align_of::<T>()) {
            return Err(MALFORMED);
        }
        return Ok(ByteRange {
            start: ptr as usize,
            len: 0,
        });
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return Err(MALFORMED);
    }
    let Some(bytes) = count.checked_mul(size_of::<T>()) else {
        return Err(MALFORMED);
    };
    if bytes > isize::MAX as usize {
        return Err(MALFORMED);
    }
    let addr = ptr as usize;
    if addr.checked_add(bytes).is_none() {
        return Err(MALFORMED);
    }
    Ok(ByteRange {
        start: addr,
        len: bytes,
    })
}

fn validate_no_overlaps(inputs: &[ByteRange], outputs: &[ByteRange]) -> Result<(), i32> {
    for (i, &out_a) in outputs.iter().enumerate() {
        for &out_b in outputs.iter().skip(i + 1) {
            if out_a.overlaps(out_b) {
                return Err(MALFORMED);
            }
        }
        for &inp in inputs {
            if out_a.overlaps(inp) {
                return Err(MALFORMED);
            }
        }
    }
    Ok(())
}

fn check_header(version: u32, size: u32, expected_size: usize) -> Result<(), i32> {
    if size as usize != expected_size {
        return Err(MALFORMED);
    }
    if version != ABI_VERSION {
        return Err(VERSION_MISMATCH);
    }
    Ok(())
}

unsafe fn read_input_struct<T: Copy>(ptr: *const T) -> Result<(T, ByteRange), i32> {
    let range = span_range(ptr, 1, false)?;
    // SAFETY: `span_range(ptr, 1, false)` verified non-null, aligned, and non-wrapping.
    Ok((std::ptr::read(ptr), range))
}

unsafe fn read_utf8_borrowed<'a>(
    ptr: *const u8,
    len: usize,
    max_len: usize,
) -> Result<(&'a str, ByteRange), i32> {
    if len > max_len {
        return Err(MALFORMED);
    }
    let range = span_range(ptr, len, true)?;
    if len == 0 {
        return Ok(("", range));
    }
    // SAFETY: `span_range` verified non-null, aligned, and bounded within `isize::MAX`.
    let bytes = std::slice::from_raw_parts(ptr, len);
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Ok((text, range)),
        _ => Err(MALFORMED),
    }
}

struct ReplyHeaderValidated {
    out_range: ByteRange,
    prompt_ptr: *mut u8,
    prompt_cap: usize,
    prompt_range: ByteRange,
    message_ptr: *mut u8,
    message_cap: usize,
    message_range: ByteRange,
}

unsafe fn validate_reply_out(
    out: *mut CurveReplyV1,
    input_ranges: &[ByteRange],
    extra_outputs: &[ByteRange],
) -> Result<ReplyHeaderValidated, i32> {
    let out_range = span_range(out, 1, false)?;
    // Check struct overlap against inputs & other outputs before reading its fields.
    let mut all_out = Vec::with_capacity(1 + extra_outputs.len());
    all_out.push(out_range);
    all_out.extend_from_slice(extra_outputs);
    validate_no_overlaps(input_ranges, &all_out)?;

    // SAFETY: caller initialized header & buffer fields; uninitialized output fields are never read.
    let version = addr_of!((*out).version).read();
    let size = addr_of!((*out).size).read();
    let reserved = addr_of!((*out).reserved).read();
    check_header(version, size, size_of::<CurveReplyV1>())?;
    if reserved != 0 {
        return Err(MALFORMED);
    }
    let prompt_ptr = addr_of!((*out).prompt).read();
    let prompt_cap = addr_of!((*out).prompt_capacity).read();
    let message_ptr = addr_of!((*out).message).read();
    let message_cap = addr_of!((*out).message_capacity).read();

    let prompt_range = span_range(prompt_ptr, prompt_cap, true)?;
    let message_range = span_range(message_ptr, message_cap, true)?;

    let mut full_out = Vec::with_capacity(3 + extra_outputs.len());
    full_out.push(out_range);
    full_out.push(prompt_range);
    full_out.push(message_range);
    full_out.extend_from_slice(extra_outputs);
    validate_no_overlaps(input_ranges, &full_out)?;

    Ok(ReplyHeaderValidated {
        out_range,
        prompt_ptr,
        prompt_cap,
        prompt_range,
        message_ptr,
        message_cap,
        message_range,
    })
}

unsafe fn write_reply(
    out: *mut CurveReplyV1,
    validated: &ReplyHeaderValidated,
    reply: &ReplyV1,
) -> Result<(), i32> {
    let prompt_bytes = reply.prompt.as_bytes();
    let message_bytes = reply.message.as_bytes();
    if prompt_bytes.len() > validated.prompt_cap || message_bytes.len() > validated.message_cap {
        // On CAPACITY, write ONLY prompt_len and message_len; leave buffers and session untouched.
        addr_of_mut!((*out).prompt_len).write(prompt_bytes.len());
        addr_of_mut!((*out).message_len).write(message_bytes.len());
        return Err(CAPACITY);
    }
    if !prompt_bytes.is_empty() {
        std::ptr::copy_nonoverlapping(
            prompt_bytes.as_ptr(),
            validated.prompt_ptr,
            prompt_bytes.len(),
        );
    }
    if !message_bytes.is_empty() {
        std::ptr::copy_nonoverlapping(
            message_bytes.as_ptr(),
            validated.message_ptr,
            message_bytes.len(),
        );
    }
    addr_of_mut!((*out).prompt_len).write(prompt_bytes.len());
    addr_of_mut!((*out).message_len).write(message_bytes.len());
    addr_of_mut!((*out).transition).write(reply.transition as u32);
    addr_of_mut!((*out).request).write(reply.request_id);
    addr_of_mut!((*out).document_revision).write(reply.document_revision);
    addr_of_mut!((*out).requested_degree).write(reply.requested_degree);
    addr_of_mut!((*out).published_sticky_degree).write(reply.published_sticky_degree.unwrap_or(0));
    addr_of_mut!((*out).close_exposed).write(u32::from(reply.close_exposed));
    addr_of_mut!((*out).point_count).write(reply.point_count as u32);
    match &reply.effect {
        Some(pkt) => {
            addr_of_mut!((*out).construction).write(pkt.construction as u32);
            addr_of_mut!((*out).effective_degree).write(pkt.effective_degree);
            addr_of_mut!((*out).effect).write(pkt.effect_id);
            addr_of_mut!((*out).effect_revision).write(pkt.document_revision);
            addr_of_mut!((*out).document_tolerance).write(pkt.document_tolerance);
        }
        None => {
            addr_of_mut!((*out).construction).write(0);
            addr_of_mut!((*out).effective_degree).write(0);
            addr_of_mut!((*out).effect).write(0);
            addr_of_mut!((*out).effect_revision).write(0);
            addr_of_mut!((*out).document_tolerance).write(0.0);
        }
    }
    let _ = (
        validated.out_range,
        validated.prompt_range,
        validated.message_range,
    );
    Ok(())
}

struct RegistryEntry {
    generation: u32,
    session: Session,
}

struct CurveRegistry {
    next_generation: u32,
    slots: Vec<Option<RegistryEntry>>,
}

impl CurveRegistry {
    fn get_mut(&mut self, handle: CurveSessionHandleV1) -> Option<&mut RegistryEntry> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get_mut(index)?.as_mut()?;
        (entry.generation == handle.generation).then_some(entry)
    }

    fn get(&self, handle: CurveSessionHandleV1) -> Option<&RegistryEntry> {
        let index = handle.slot.checked_sub(1)? as usize;
        let entry = self.slots.get(index)?.as_ref()?;
        (entry.generation == handle.generation).then_some(entry)
    }
}

static CURVE_REGISTRY: Mutex<CurveRegistry> = Mutex::new(CurveRegistry {
    next_generation: 1,
    slots: Vec::new(),
});

fn with_registry<T: Copy>(fallback: T, f: impl FnOnce(&mut CurveRegistry) -> T) -> T {
    catch_unwind(AssertUnwindSafe(|| match CURVE_REGISTRY.lock() {
        Ok(mut guard) => f(&mut guard),
        Err(_) => fallback,
    }))
    .unwrap_or(fallback)
}

/// Family-local C-ABI version (`1`).
#[no_mangle]
pub extern "C" fn nc_curve_v1_abi_version() -> u32 {
    ABI_VERSION
}

/// Create a new `create_control_curve_v1` session.
///
/// # Safety
/// `config` must point to a readable, aligned, initialized `CurveSessionConfigV1`,
/// and `config.model_unit` must be valid UTF-8 for `config.model_unit_len` bytes when
/// non-zero. `out_reply` must be writable, with `prompt`/`message` writable for
/// `prompt_capacity`/`message_capacity` bytes (null permitted only when capacity is 0).
/// `out_session` must point to writable storage for one `CurveSessionHandleV1` (may be
/// uninitialized). All pointers must remain valid for the duration of the call and must
/// not overlap.
#[no_mangle]
pub unsafe extern "C" fn nc_curve_v1_session_create(
    config: *const CurveSessionConfigV1,
    out_reply: *mut CurveReplyV1,
    out_session: *mut CurveSessionHandleV1,
) -> i32 {
    let Ok((cfg, cfg_range)) = read_input_struct(config) else {
        return MALFORMED;
    };
    if let Err(status) = check_header(cfg.version, cfg.size, size_of::<CurveSessionConfigV1>()) {
        return status;
    }
    if cfg.reserved != 0 {
        return MALFORMED;
    }
    let Ok((unit, unit_range)) =
        read_utf8_borrowed(cfg.model_unit, cfg.model_unit_len, MAX_TEXT_BYTES_V1)
    else {
        return MALFORMED;
    };
    let Ok(out_sess_range) = span_range(out_session, 1, false) else {
        return MALFORMED;
    };
    let input_ranges = [cfg_range, unit_range];
    let validated_reply = match validate_reply_out(out_reply, &input_ranges, &[out_sess_range]) {
        Ok(v) => v,
        Err(status) => return status,
    };

    with_registry(FAILED, |registry| {
        let slot = registry
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(registry.slots.len());
        if slot == MAX_SESSIONS_V1 {
            return LIMIT;
        }
        let Some(next_gen) = registry.next_generation.checked_add(1) else {
            return LIMIT;
        };
        let session_cfg = SessionConfigV1 {
            schema_version: SCHEMA_VERSION_V1,
            session_id: u64::from(registry.next_generation),
            document_id: cfg.document_id,
            document_revision: cfg.document_revision,
            document_tolerance: cfg.document_tolerance,
            sticky_degree: cfg.sticky_degree,
            cplane: CPlane {
                origin: cfg.cplane_origin,
                x: cfg.cplane_xaxis,
                y: cfg.cplane_yaxis,
                z: cfg.cplane_zaxis,
            },
            model_unit: unit.to_owned(),
        };
        let (session, reply) = match Session::begin(session_cfg) {
            Ok(pair) => pair,
            Err(err) => return err.status_code(),
        };
        if let Err(status) = write_reply(out_reply, &validated_reply, &reply) {
            return status;
        }
        let generation = registry.next_generation;
        registry.next_generation = next_gen;
        let entry = Some(RegistryEntry {
            generation,
            session,
        });
        if let Some(target) = registry.slots.get_mut(slot) {
            *target = entry;
        } else {
            registry.slots.push(entry);
        }
        std::ptr::write(
            out_session,
            CurveSessionHandleV1 {
                slot: slot as u32 + 1,
                generation,
            },
        );
        OK
    })
}

/// Feed one input event to an active `create_control_curve_v1` session.
///
/// # Safety
/// `input` must point to a readable, aligned, initialized `CurveInputRecordV1`, with
/// `input.model_unit` readable for `input.model_unit_len` bytes and `input.text` readable
/// for `input.text_len` bytes when `kind == INPUT_TEXT_V1` (null permitted only when
/// length is 0). `out_reply` must be writable with initialized header fields and
/// `prompt`/`message` writable for `prompt_capacity`/`message_capacity` bytes (null
/// permitted only when capacity is 0). All spans must remain valid for the call and
/// must not overlap.
#[no_mangle]
pub unsafe extern "C" fn nc_curve_v1_session_feed(
    session: CurveSessionHandleV1,
    input: *const CurveInputRecordV1,
    out_reply: *mut CurveReplyV1,
) -> i32 {
    let Ok((rec, rec_range)) = read_input_struct(input) else {
        return MALFORMED;
    };
    if let Err(status) = check_header(rec.version, rec.size, size_of::<CurveInputRecordV1>()) {
        return status;
    }
    if rec.flags & !INPUT_FLAG_SUSPEND_AUTOCLOSE_V1 != 0 {
        return MALFORMED;
    }
    let suspend_autoclose = rec.flags & INPUT_FLAG_SUSPEND_AUTOCLOSE_V1 != 0;
    let Ok((unit, unit_range)) =
        read_utf8_borrowed(rec.model_unit, rec.model_unit_len, MAX_TEXT_BYTES_V1)
    else {
        return MALFORMED;
    };
    let (kind, text_range) = match rec.kind {
        INPUT_ENTER_V1 => {
            if !rec.text.is_null() || rec.text_len != 0 || rec.point != [0.0; 3] {
                return MALFORMED;
            }
            (InputKindV1::Enter, ByteRange { start: 0, len: 0 })
        }
        INPUT_CANCEL_V1 => {
            if !rec.text.is_null() || rec.text_len != 0 || rec.point != [0.0; 3] {
                return MALFORMED;
            }
            (InputKindV1::Cancel, ByteRange { start: 0, len: 0 })
        }
        INPUT_POINT_V1 => {
            if !rec.text.is_null() || rec.text_len != 0 {
                return MALFORMED;
            }
            (
                InputKindV1::Point {
                    point: rec.point,
                    suspend_autoclose,
                },
                ByteRange { start: 0, len: 0 },
            )
        }
        INPUT_TEXT_V1 => {
            if rec.point != [0.0; 3] {
                return MALFORMED;
            }
            let Ok((text_str, t_range)) =
                read_utf8_borrowed(rec.text, rec.text_len, MAX_TEXT_BYTES_V1)
            else {
                return MALFORMED;
            };
            (
                InputKindV1::Text {
                    text: text_str.to_owned(),
                    suspend_autoclose,
                },
                t_range,
            )
        }
        _ => return MALFORMED,
    };

    let input_ranges = [rec_range, unit_range, text_range];
    let validated_reply = match validate_reply_out(out_reply, &input_ranges, &[]) {
        Ok(v) => v,
        Err(status) => return status,
    };

    let req = InputRequestV1 {
        schema_version: SCHEMA_VERSION_V1,
        request_id: rec.request,
        document_revision: rec.document_revision,
        kind,
        cplane: CPlane {
            origin: rec.cplane_origin,
            x: rec.cplane_xaxis,
            y: rec.cplane_yaxis,
            z: rec.cplane_zaxis,
        },
        model_unit: unit.to_owned(),
    };

    with_registry(FAILED, |registry| {
        let Some(entry) = registry.get_mut(session) else {
            return STALE;
        };
        match entry
            .session
            .feed_with_delivery(req, |reply| write_reply(out_reply, &validated_reply, reply))
        {
            Ok(_) => OK,
            Err(err) => err.status_code(),
        }
    })
}

/// Exclusively claim the pending packet and copy its typed metadata and ordered points.
///
/// On `CAPACITY`, writes only `point_count` and leaves the `points` buffer and session state unchanged.
/// Host command dispatch must complete consumer commit/rollback and call
/// `nc_curve_v1_session_resolve` before racing a terminal `Failed`/`Cancelled`
/// resolution or `nc_curve_v1_session_destroy`.
///
/// # Safety
/// `claim` must point to a `CurvePacketClaimV1` whose input fields (`version`, `size`,
/// `reserved`, `request`, `effect`, `document_revision`, `points`, `points_capacity`) are
/// initialized; `points` must cover `points_capacity` `[f64; 3]` entries without overlapping.
#[no_mangle]
pub unsafe extern "C" fn nc_curve_v1_session_claim_packet(
    session: CurveSessionHandleV1,
    claim: *mut CurvePacketClaimV1,
) -> i32 {
    let Ok(claim_range) = span_range(claim, 1, false) else {
        return MALFORMED;
    };
    let version = addr_of!((*claim).version).read();
    let size = addr_of!((*claim).size).read();
    let reserved = addr_of!((*claim).reserved).read();
    if let Err(status) = check_header(version, size, size_of::<CurvePacketClaimV1>()) {
        return status;
    }
    if reserved != 0 {
        return MALFORMED;
    }
    let request = addr_of!((*claim).request).read();
    let effect = addr_of!((*claim).effect).read();
    let revision = addr_of!((*claim).document_revision).read();
    let points_ptr = addr_of!((*claim).points).read();
    let points_cap = addr_of!((*claim).points_capacity).read();
    let Ok(points_range) = span_range(points_ptr, points_cap, true) else {
        return MALFORMED;
    };
    if validate_no_overlaps(&[], &[claim_range, points_range]).is_err() {
        return MALFORMED;
    }

    with_registry(FAILED, |registry| {
        let Some(entry) = registry.get_mut(session) else {
            return STALE;
        };
        let (next, packet) = match entry.session.claim_packet(request, effect, revision) {
            Ok(pair) => pair,
            Err(err) => return err.status_code(),
        };
        let count = packet.control_points.len();
        if count > points_cap {
            addr_of_mut!((*claim).point_count).write(count as u32);
            return CAPACITY;
        }
        if count > 0 {
            std::ptr::copy_nonoverlapping(packet.control_points.as_ptr(), points_ptr, count);
        }
        addr_of_mut!((*claim).family_id).write(packet.family_id);
        addr_of_mut!((*claim).op_id).write(packet.op_id);
        addr_of_mut!((*claim).construction).write(packet.construction as u32);
        addr_of_mut!((*claim).requested_degree).write(packet.requested_degree);
        addr_of_mut!((*claim).effective_degree).write(packet.effective_degree);
        addr_of_mut!((*claim).point_count).write(count as u32);
        addr_of_mut!((*claim).effect_revision).write(packet.document_revision);
        addr_of_mut!((*claim).reserved_out).write(0);
        addr_of_mut!((*claim).document_tolerance).write(packet.document_tolerance);
        addr_of_mut!((*claim).document_id).write(packet.document_id);
        entry.session = next;
        OK
    })
}

/// Read-only serialization of the pending packet into a caller-owned `u8` buffer.
///
/// Capacity retry never advances session state, allocates twice, or consumes the effect.
///
/// # Safety
/// `out_len` must point to writable aligned `usize` storage (may be uninitialized);
/// `out_buf` must be writable for `capacity` bytes when `capacity > 0` (null permitted
/// only when `capacity == 0`). Both spans must remain valid for the call and must not
/// overlap.
#[no_mangle]
pub unsafe extern "C" fn nc_curve_v1_session_serialize_packet(
    session: CurveSessionHandleV1,
    request: u64,
    effect: u64,
    out_buf: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> i32 {
    let Ok(len_range) = span_range(out_len, 1, false) else {
        return MALFORMED;
    };
    let Ok(buf_range) = span_range(out_buf, capacity, true) else {
        return MALFORMED;
    };
    if validate_no_overlaps(&[], &[len_range, buf_range]).is_err() {
        return MALFORMED;
    }

    with_registry(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let packet = match entry.session.pending_packet(request, effect) {
            Ok(pkt) => pkt,
            Err(err) => return err.status_code(),
        };
        let required = packet.total_size as usize;
        std::ptr::write(out_len, required);
        if required > capacity {
            return CAPACITY;
        }
        let Ok(bytes) = packet.encode_v1() else {
            return FAILED;
        };
        if bytes.len() != required {
            return FAILED;
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len());
        }
        OK
    })
}

/// Resolve the pending effect of a `create_control_curve_v1` session.
///
/// Host command dispatch owns per-session lifecycle ordering: once
/// `nc_curve_v1_session_claim_packet` transfers the effect, no concurrent
/// `Failed`/`Cancelled` resolution or handle teardown may race the claimant's
/// document commit and `Applied` resolution.
///
/// # Safety
/// `result` must point to a readable, aligned, initialized `CurveEffectResultV1`, with
/// `result.text` readable for `result.text_len` bytes (null permitted only when length
/// is 0). `out_reply` must be writable with initialized header fields and `prompt`/
/// `message` writable for `prompt_capacity`/`message_capacity` bytes (null permitted
/// only when capacity is 0). All spans must remain valid for the call and must not
/// overlap.
#[no_mangle]
pub unsafe extern "C" fn nc_curve_v1_session_resolve(
    session: CurveSessionHandleV1,
    result: *const CurveEffectResultV1,
    out_reply: *mut CurveReplyV1,
) -> i32 {
    let Ok((res, res_range)) = read_input_struct(result) else {
        return MALFORMED;
    };
    if let Err(status) = check_header(res.version, res.size, size_of::<CurveEffectResultV1>()) {
        return status;
    }
    if res.reserved != 0 {
        return MALFORMED;
    }
    let Ok((text_str, text_range)) = read_utf8_borrowed(res.text, res.text_len, MAX_TEXT_BYTES_V1)
    else {
        return MALFORMED;
    };
    let outcome = match res.outcome {
        OUTCOME_APPLIED_V1 => EffectOutcomeV1::Applied {
            revision: res.document_revision,
            display_name: text_str.to_owned(),
        },
        OUTCOME_FAILED_V1 => EffectOutcomeV1::Failed {
            revision: res.document_revision,
            reason: text_str.to_owned(),
        },
        OUTCOME_CANCELLED_V1 => {
            if !text_str.is_empty() {
                return MALFORMED;
            }
            EffectOutcomeV1::Cancelled {
                revision: res.document_revision,
            }
        }
        _ => return MALFORMED,
    };

    let input_ranges = [res_range, text_range];
    let validated_reply = match validate_reply_out(out_reply, &input_ranges, &[]) {
        Ok(v) => v,
        Err(status) => return status,
    };

    with_registry(FAILED, |registry| {
        let Some(entry) = registry.get_mut(session) else {
            return STALE;
        };
        let (next, reply) = match entry.session.resolve(res.request, res.effect, outcome) {
            Ok(pair) => pair,
            Err(err) => return err.status_code(),
        };
        if let Err(status) = write_reply(out_reply, &validated_reply, &reply) {
            return status;
        }
        entry.session = next;
        OK
    })
}

/// Read-only snapshot of live `create_control_curve_v1` session state.
///
/// # Safety
/// `out_state` must point to writable aligned `CurveSessionSnapshotV1` whose input
/// fields (`version`, `size`, `reserved`, `points`, `points_capacity`) are initialized;
/// `points` must point to writable storage for `points_capacity` `[f64; 3]` entries
/// (null permitted only when `points_capacity == 0`). Both spans must remain valid for
/// the call and must not overlap.
#[no_mangle]
pub unsafe extern "C" fn nc_curve_v1_session_state(
    session: CurveSessionHandleV1,
    out_state: *mut CurveSessionSnapshotV1,
) -> i32 {
    let Ok(state_range) = span_range(out_state, 1, false) else {
        return MALFORMED;
    };
    let version = addr_of!((*out_state).version).read();
    let size = addr_of!((*out_state).size).read();
    let reserved = addr_of!((*out_state).reserved).read();
    if let Err(status) = check_header(version, size, size_of::<CurveSessionSnapshotV1>()) {
        return status;
    }
    if reserved != 0 {
        return MALFORMED;
    }
    let points_ptr = addr_of!((*out_state).points).read();
    let points_cap = addr_of!((*out_state).points_capacity).read();
    let Ok(points_range) = span_range(points_ptr, points_cap, true) else {
        return MALFORMED;
    };
    if validate_no_overlaps(&[], &[state_range, points_range]).is_err() {
        return MALFORMED;
    }

    with_registry(FAILED, |registry| {
        let Some(entry) = registry.get(session) else {
            return STALE;
        };
        let snap = entry.session.snapshot();
        if snap.point_count > points_cap {
            addr_of_mut!((*out_state).point_count).write(snap.point_count as u32);
            return CAPACITY;
        }
        if snap.point_count > 0 {
            std::ptr::copy_nonoverlapping(snap.points.as_ptr(), points_ptr, snap.point_count);
        }
        addr_of_mut!((*out_state).point_count).write(snap.point_count as u32);
        addr_of_mut!((*out_state).requested_degree).write(snap.requested_degree);
        addr_of_mut!((*out_state).sticky_degree).write(snap.sticky_degree);
        addr_of_mut!((*out_state).published_sticky_degree)
            .write(snap.published_sticky_degree.unwrap_or(0));
        addr_of_mut!((*out_state).close_exposed).write(u32::from(snap.close_exposed));
        addr_of_mut!((*out_state).pending_option).write(u32::from(snap.has_pending_option));
        addr_of_mut!((*out_state).closed).write(u32::from(snap.closed));
        addr_of_mut!((*out_state).has_pending_effect).write(u32::from(snap.has_pending_effect));
        addr_of_mut!((*out_state).reserved_out).write(0);
        OK
    })
}

/// Destroy a `create_control_curve_v1` session handle.
///
/// Host callers must not destroy a handle while an exclusive packet claimant is
/// still committing or publishing its claimed packet.
#[no_mangle]
pub extern "C" fn nc_curve_v1_session_destroy(session: CurveSessionHandleV1) -> i32 {
    with_registry(FAILED, |registry| {
        let Some(index) = session.slot.checked_sub(1).map(|i| i as usize) else {
            return STALE;
        };
        let Some(slot) = registry.slots.get_mut(index) else {
            return STALE;
        };
        let Some(entry) = slot.as_ref() else {
            return STALE;
        };
        if entry.generation != session.generation {
            return STALE;
        }
        *slot = None;
        OK
    })
}

/// Number of live sessions in the `create_control_curve_v1` registry (diagnostic only).
#[no_mangle]
pub extern "C" fn nc_curve_v1_session_count() -> u32 {
    with_registry(u32::MAX, |registry| {
        registry.slots.iter().flatten().count() as u32
    })
}
