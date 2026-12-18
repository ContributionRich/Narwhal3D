//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact Leader annotation geometry, style-driven text attachment, landing
//! evaluation, arrow-head geometry, and CRC-32-protected binary record
//! serialization round-trip.
//!
//! All computations operate purely on exact 3-D world coordinates and active
//! plane frames. No tessellated or mesh-derived proxy is ever substituted.

/// Geometric epsilon used to guard against zero-length segments and degenerate
/// axes.
pub const LEADER_EPS: f64 = 1e-12;

/// Maximum number of vertices permitted in a single leader polyline.
pub const MAX_LEADER_POINTS: usize = 65_536;

/// Maximum UTF-8 byte length permitted for leader annotation text.
pub const MAX_LEADER_TEXT_BYTES: usize = 16_384;

/// Maximum UTF-8 byte length permitted for style or font names.
pub const MAX_STYLE_NAME_BYTES: usize = 256;

/// Maximum encoded byte length permitted for a binary leader annotation record.
pub const MAX_LEADER_RECORD_BYTES: usize = 4 * 1024 * 1024;

/// Magic header for versioned exact leader annotation records.
pub const LEADER_RECORD_MAGIC: [u8; 8] = *b"NWLEADER";

/// Current binary leader annotation record format version.
pub const LEADER_RECORD_VERSION: u32 = 1;

/// Three-dimensional world point `[x, y, z]`.
pub type Point3 = [f64; 3];

/// Three-dimensional direction vector `[dx, dy, dz]`.
pub type Vec3 = [f64; 3];

/// Supported leader arrowhead styles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ArrowType {
    /// Filled triangular arrowhead whose tip sits at the first leader point.
    SolidTriangle = 0,
    /// Open V-shaped arrowhead whose tip sits at the first leader point.
    OpenArrow = 1,
    /// Architectural diagonal tick centred on the first leader point.
    Tick = 2,
    /// Circular dot centred on the first leader point.
    Dot = 3,
    /// No arrowhead geometry; polyline starts directly at the first point.
    None = 4,
}

impl ArrowType {
    fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::SolidTriangle),
            1 => Some(Self::OpenArrow),
            2 => Some(Self::Tick),
            3 => Some(Self::Dot),
            4 => Some(Self::None),
            _ => None,
        }
    }
}

/// Deterministic landing and text-attachment direction mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LandingMode {
    /// Follows the last segment's exact unit tangent direction.
    Auto = 0,
    /// Projects the attachment direction onto the leader plane's horizontal X axis,
    /// preserving the left/right sense of the last segment.
    Horizontal = 1,
    /// Explicitly follows the last segment's exact unit tangent direction.
    Aligned = 2,
}

impl LandingMode {
    fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Auto),
            1 => Some(Self::Horizontal),
            2 => Some(Self::Aligned),
            _ => None,
        }
    }
}

/// Right-handed orthonormal plane frame in which the leader annotation lies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LeaderPlane {
    pub origin: Point3,
    pub x_axis: Vec3,
    pub y_axis: Vec3,
    pub z_axis: Vec3,
}

impl LeaderPlane {
    /// World XY plane at the origin.
    pub const WORLD_TOP: Self = Self {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };

    /// Validate that all components are finite, axes are unit length, and the
    /// frame is right-handed orthonormal within `1e-6`.
    pub fn validate(&self) -> Result<(), LeaderError> {
        if !finite3(self.origin)
            || !finite3(self.x_axis)
            || !finite3(self.y_axis)
            || !finite3(self.z_axis)
        {
            return Err(LeaderError::InvalidPlane);
        }
        let lx = norm3(self.x_axis);
        let ly = norm3(self.y_axis);
        let lz = norm3(self.z_axis);
        if !lx.is_finite()
            || !ly.is_finite()
            || !lz.is_finite()
            || (lx - 1.0).abs() > 1e-6
            || (ly - 1.0).abs() > 1e-6
            || (lz - 1.0).abs() > 1e-6
        {
            return Err(LeaderError::InvalidPlane);
        }
        let dxy = dot3(self.x_axis, self.y_axis);
        let dxz = dot3(self.x_axis, self.z_axis);
        let dyz = dot3(self.y_axis, self.z_axis);
        if !dxy.is_finite()
            || !dxz.is_finite()
            || !dyz.is_finite()
            || dxy.abs() > 1e-6
            || dxz.abs() > 1e-6
            || dyz.abs() > 1e-6
        {
            return Err(LeaderError::InvalidPlane);
        }
        let cross_xy = cross3(self.x_axis, self.y_axis);
        if dot3(cross_xy, self.z_axis) <= 0.5 {
            return Err(LeaderError::InvalidPlane);
        }
        Ok(())
    }
}

impl Default for LeaderPlane {
    fn default() -> Self {
        Self::WORLD_TOP
    }
}

/// Annotation style properties controlling leader appearance and text gap.
#[derive(Clone, Debug, PartialEq)]
pub struct LeaderStyle {
    pub style_name: String,
    pub font_name: String,
    pub text_height: f64,
    pub text_gap: f64,
    pub arrow_size: f64,
    pub arrow_type: ArrowType,
    pub landing_mode: LandingMode,
    pub landing_length: f64,
}

impl Default for LeaderStyle {
    fn default() -> Self {
        Self {
            style_name: "Default".to_owned(),
            font_name: "Arial".to_owned(),
            text_height: 1.0,
            text_gap: 0.25,
            arrow_size: 1.0,
            arrow_type: ArrowType::SolidTriangle,
            landing_mode: LandingMode::Auto,
            landing_length: 0.0,
        }
    }
}

impl LeaderStyle {
    /// Validate all style parameters without panicking.
    pub fn validate(&self) -> Result<(), LeaderError> {
        if self.style_name.trim().is_empty()
            || self.style_name.len() > MAX_STYLE_NAME_BYTES
            || self.style_name.bytes().any(|b| b == 0)
        {
            return Err(LeaderError::InvalidStyleName);
        }
        if self.font_name.trim().is_empty()
            || self.font_name.len() > MAX_STYLE_NAME_BYTES
            || self.font_name.bytes().any(|b| b == 0)
        {
            return Err(LeaderError::InvalidFontName);
        }
        if !self.text_height.is_finite() || self.text_height <= 0.0 {
            return Err(LeaderError::InvalidTextHeight);
        }
        if !self.text_gap.is_finite() || self.text_gap < 0.0 {
            return Err(LeaderError::InvalidTextGap);
        }
        if !self.arrow_size.is_finite() || self.arrow_size < 0.0 {
            return Err(LeaderError::InvalidArrowSize);
        }
        if !self.landing_length.is_finite() || self.landing_length < 0.0 {
            return Err(LeaderError::InvalidLandingLength);
        }
        Ok(())
    }
}

/// One exact straight segment of a leader polyline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LeaderSegment {
    pub start: Point3,
    pub end: Point3,
    pub length: f64,
    pub unit_dir: Vec3,
}

/// Exact arrowhead geometry anchored at the first leader vertex.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArrowHeadGeometry {
    pub arrow_type: ArrowType,
    /// Exact arrow tip world coordinate (`points[0]`).
    pub tip: Point3,
    /// Unit direction pointing along the first segment toward `tip`.
    pub shaft_dir: Vec3,
    pub size: f64,
    pub left_wing: Point3,
    pub right_wing: Point3,
}

/// Validated, exact leader annotation geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct LeaderGeometry {
    pub points: Vec<Point3>,
    pub segments: Vec<LeaderSegment>,
    pub plane: LeaderPlane,
    pub text: String,
    pub style: LeaderStyle,
    /// Exact arrow tip (`points[0]`).
    pub arrow_tip: Point3,
    pub arrow_head: ArrowHeadGeometry,
    /// Exact final polyline vertex (`points[points.len() - 1]`).
    pub last_point: Point3,
    /// Unit tangent direction of the final polyline segment (`unit(last - prev)`).
    pub last_unit_dir: Vec3,
    /// Start point of the optional landing tail (`last_point`).
    pub landing_start: Point3,
    /// End point of the optional landing tail (`last_point + attach_dir * landing_length`).
    pub landing_end: Point3,
    /// Exact attachment point for the leader text (`landing_end + attach_dir * text_gap`).
    pub text_attachment_point: Point3,
    /// Sum of exact polyline segment lengths.
    pub total_length: f64,
}

/// Structured error returned by pure leader geometry validation and serialization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaderError {
    TooFewPoints,
    TooManyPoints,
    NonFiniteCoordinate,
    CoincidentConsecutivePoints,
    InvalidTextGap,
    InvalidTextHeight,
    InvalidArrowSize,
    InvalidLandingLength,
    InvalidPlane,
    EmptyText,
    TextTooLong,
    InvalidStyleName,
    InvalidFontName,
    Overflow,
    InvalidSegmentIndex,
    InvalidParameter,
    InvalidRecord,
}

#[inline]
fn finite3(v: [f64; 3]) -> bool {
    let [x, y, z] = v;
    x.is_finite() && y.is_finite() && z.is_finite()
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    [ax - bx, ay - by, az - bz]
}

#[inline]
fn add_scaled3(a: [f64; 3], d: [f64; 3], s: f64) -> [f64; 3] {
    let [ax, ay, az] = a;
    let [dx, dy, dz] = d;
    [ax + dx * s, ay + dy * s, az + dz * s]
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    ax * bx + ay * by + az * bz
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx]
}

#[inline]
fn norm3(a: [f64; 3]) -> f64 {
    let [x, y, z] = a;
    let scale = x.abs().max(y.abs()).max(z.abs());
    if scale == 0.0 || !scale.is_finite() {
        return scale;
    }
    let sx = x / scale;
    let sy = y / scale;
    let sz = z / scale;
    scale * (sx * sx + sy * sy + sz * sz).sqrt()
}

#[inline]
fn unit3(a: [f64; 3]) -> Option<Vec3> {
    if !finite3(a) {
        return None;
    }
    let len = norm3(a);
    if !len.is_finite() || len <= LEADER_EPS {
        return None;
    }
    let [x, y, z] = a;
    let out = [x / len, y / len, z / len];
    finite3(out).then_some(out)
}

fn compute_arrow_head(
    tip: Point3,
    first_unit_dir: Vec3,
    plane: LeaderPlane,
    style: &LeaderStyle,
) -> Result<ArrowHeadGeometry, LeaderError> {
    let [fx, fy, fz] = first_unit_dir;
    let shaft_dir = [-fx, -fy, -fz];
    let lateral = unit3(cross3(plane.z_axis, shaft_dir))
        .or_else(|| unit3(cross3(plane.x_axis, shaft_dir)))
        .or_else(|| unit3(cross3(plane.y_axis, shaft_dir)))
        .ok_or(LeaderError::InvalidPlane)?;

    let size = style.arrow_size;
    let (left_wing, right_wing) = if size == 0.0 || style.arrow_type == ArrowType::None {
        (tip, tip)
    } else {
        let back = add_scaled3(tip, shaft_dir, -size);
        let spread = 0.35 * size;
        let left = add_scaled3(back, lateral, spread);
        let right = add_scaled3(back, lateral, -spread);
        if !finite3(left) || !finite3(right) {
            return Err(LeaderError::Overflow);
        }
        (left, right)
    };

    Ok(ArrowHeadGeometry {
        arrow_type: style.arrow_type,
        tip,
        shaft_dir,
        size,
        left_wing,
        right_wing,
    })
}

fn resolve_attach_dir(last_unit_dir: Vec3, plane: LeaderPlane, mode: LandingMode) -> Vec3 {
    match mode {
        LandingMode::Auto | LandingMode::Aligned => last_unit_dir,
        LandingMode::Horizontal => {
            let proj_x = dot3(last_unit_dir, plane.x_axis);
            if proj_x < 0.0 {
                let [xx, xy, xz] = plane.x_axis;
                [-xx, -xy, -xz]
            } else {
                plane.x_axis
            }
        }
    }
}

/// Build and validate an exact `LeaderGeometry` from polyline vertices, text,
/// plane frame, and annotation style.
pub fn build_leader(
    points: &[Point3],
    text: &str,
    plane: LeaderPlane,
    style: &LeaderStyle,
) -> Result<LeaderGeometry, LeaderError> {
    plane.validate()?;
    style.validate()?;

    if points.len() < 2 {
        return Err(LeaderError::TooFewPoints);
    }
    if points.len() > MAX_LEADER_POINTS {
        return Err(LeaderError::TooManyPoints);
    }
    if text.len() > MAX_LEADER_TEXT_BYTES {
        return Err(LeaderError::TextTooLong);
    }
    if text.trim().is_empty() || text.bytes().any(|b| b == 0) {
        return Err(LeaderError::EmptyText);
    }

    for &pt in points {
        if !finite3(pt) {
            return Err(LeaderError::NonFiniteCoordinate);
        }
    }

    let mut segments = Vec::with_capacity(points.len() - 1);
    let mut total_length = 0.0_f64;

    for pair in points.windows(2) {
        let [start, end] = pair else {
            return Err(LeaderError::TooFewPoints);
        };
        let delta = sub3(*end, *start);
        if !finite3(delta) {
            return Err(LeaderError::Overflow);
        }
        let length = norm3(delta);
        if !length.is_finite() {
            return Err(LeaderError::Overflow);
        }
        if length <= LEADER_EPS {
            return Err(LeaderError::CoincidentConsecutivePoints);
        }
        let unit_dir = unit3(delta).ok_or(LeaderError::CoincidentConsecutivePoints)?;
        total_length += length;
        if !total_length.is_finite() {
            return Err(LeaderError::Overflow);
        }
        segments.push(LeaderSegment {
            start: *start,
            end: *end,
            length,
            unit_dir,
        });
    }

    let first_seg = segments.first().ok_or(LeaderError::TooFewPoints)?;
    let last_seg = segments.last().ok_or(LeaderError::TooFewPoints)?;

    let arrow_tip = first_seg.start;
    let arrow_head = compute_arrow_head(arrow_tip, first_seg.unit_dir, plane, style)?;

    let last_point = last_seg.end;
    let last_unit_dir = last_seg.unit_dir;
    let attach_dir = resolve_attach_dir(last_unit_dir, plane, style.landing_mode);

    let landing_start = last_point;
    let landing_end = add_scaled3(landing_start, attach_dir, style.landing_length);
    let text_attachment_point = add_scaled3(landing_end, attach_dir, style.text_gap);

    if !finite3(landing_end) || !finite3(text_attachment_point) {
        return Err(LeaderError::Overflow);
    }

    Ok(LeaderGeometry {
        points: points.to_vec(),
        segments,
        plane,
        text: text.to_owned(),
        style: style.clone(),
        arrow_tip,
        arrow_head,
        last_point,
        last_unit_dir,
        landing_start,
        landing_end,
        text_attachment_point,
        total_length,
    })
}

/// Split multi-line annotation text into logical lines, stripping a trailing
/// `\r` from CRLF line endings while preserving empty interior lines.
pub fn leader_text_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

/// Evaluate an exact point on segment `segment_index` at local parameter
/// `t` in `[0.0, 1.0]`.
pub fn evaluate_polyline_at(
    points: &[Point3],
    segment_index: usize,
    t: f64,
) -> Result<Point3, LeaderError> {
    if !t.is_finite() || !(0.0..=1.0).contains(&t) {
        return Err(LeaderError::InvalidParameter);
    }
    let start = points
        .get(segment_index)
        .copied()
        .ok_or(LeaderError::InvalidSegmentIndex)?;
    let end = points
        .get(segment_index + 1)
        .copied()
        .ok_or(LeaderError::InvalidSegmentIndex)?;
    if !finite3(start) || !finite3(end) {
        return Err(LeaderError::NonFiniteCoordinate);
    }
    let [sx, sy, sz] = start;
    let [ex, ey, ez] = end;
    let one_minus_t = 1.0 - t;
    let out = [
        sx * one_minus_t + ex * t,
        sy * one_minus_t + ey * t,
        sz * one_minus_t + ez * t,
    ];
    if !finite3(out) {
        return Err(LeaderError::Overflow);
    }
    Ok(out)
}

const fn build_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC32_TABLE: [u32; 256] = build_crc32_table();

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        let idx = ((crc ^ (b as u32)) & 0xff) as usize;
        let entry = CRC32_TABLE.get(idx).copied().unwrap_or(0);
        crc = (crc >> 8) ^ entry;
    }
    !crc
}

fn push_point3(buf: &mut Vec<u8>, pt: Point3) {
    let [x, y, z] = pt;
    buf.extend_from_slice(&x.to_le_bytes());
    buf.extend_from_slice(&y.to_le_bytes());
    buf.extend_from_slice(&z.to_le_bytes());
}

fn push_len_prefixed_str(buf: &mut Vec<u8>, s: &str) -> Result<(), LeaderError> {
    let len = u32::try_from(s.len()).map_err(|_| LeaderError::Overflow)?;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

/// Encode a validated leader annotation into an exact, CRC-32-protected binary
/// record for lossless interchange and round-trip verification.
pub fn encode_leader_record_v1(leader: &LeaderGeometry) -> Result<Vec<u8>, LeaderError> {
    let rebuilt = build_leader(&leader.points, &leader.text, leader.plane, &leader.style)?;
    if &rebuilt != leader {
        return Err(LeaderError::InvalidRecord);
    }

    let mut out = Vec::new();
    out.extend_from_slice(&LEADER_RECORD_MAGIC);
    out.extend_from_slice(&LEADER_RECORD_VERSION.to_le_bytes());

    push_point3(&mut out, leader.plane.origin);
    push_point3(&mut out, leader.plane.x_axis);
    push_point3(&mut out, leader.plane.y_axis);
    push_point3(&mut out, leader.plane.z_axis);

    push_len_prefixed_str(&mut out, &leader.style.style_name)?;
    push_len_prefixed_str(&mut out, &leader.style.font_name)?;
    out.extend_from_slice(&leader.style.text_height.to_le_bytes());
    out.extend_from_slice(&leader.style.text_gap.to_le_bytes());
    out.extend_from_slice(&leader.style.arrow_size.to_le_bytes());
    out.push(leader.style.arrow_type as u8);
    out.push(leader.style.landing_mode as u8);
    out.extend_from_slice(&leader.style.landing_length.to_le_bytes());

    let point_count = u32::try_from(leader.points.len()).map_err(|_| LeaderError::Overflow)?;
    out.extend_from_slice(&point_count.to_le_bytes());
    for &pt in &leader.points {
        if !finite3(pt) {
            return Err(LeaderError::NonFiniteCoordinate);
        }
        push_point3(&mut out, pt);
    }

    push_len_prefixed_str(&mut out, &leader.text)?;

    if out.len().saturating_add(4) > MAX_LEADER_RECORD_BYTES {
        return Err(LeaderError::Overflow);
    }
    let checksum = crc32(&out);
    out.extend_from_slice(&checksum.to_le_bytes());
    Ok(out)
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], LeaderError> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or(LeaderError::InvalidRecord)?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or(LeaderError::InvalidRecord)?;
        self.offset = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, LeaderError> {
        let b = self.take(1)?;
        b.first().copied().ok_or(LeaderError::InvalidRecord)
    }

    fn read_u32(&mut self) -> Result<u32, LeaderError> {
        let b = self.take(4)?;
        let arr: [u8; 4] = b.try_into().map_err(|_| LeaderError::InvalidRecord)?;
        Ok(u32::from_le_bytes(arr))
    }

    fn read_f64(&mut self) -> Result<f64, LeaderError> {
        let b = self.take(8)?;
        let arr: [u8; 8] = b.try_into().map_err(|_| LeaderError::InvalidRecord)?;
        Ok(f64::from_le_bytes(arr))
    }

    fn read_point3(&mut self) -> Result<Point3, LeaderError> {
        let x = self.read_f64()?;
        let y = self.read_f64()?;
        let z = self.read_f64()?;
        Ok([x, y, z])
    }

    fn read_str(&mut self, max_len: usize) -> Result<String, LeaderError> {
        let len = self.read_u32()? as usize;
        if len > max_len {
            return Err(LeaderError::InvalidRecord);
        }
        let raw = self.take(len)?;
        let text = std::str::from_utf8(raw).map_err(|_| LeaderError::InvalidRecord)?;
        Ok(text.to_owned())
    }
}

/// Decode and re-validate a binary leader annotation record created by
/// [`encode_leader_record_v1`]. Rejects corrupted CRCs, truncated/trailing
/// bytes, invalid enum tags, and invalid geometric/style invariants.
pub fn decode_leader_record_v1(bytes: &[u8]) -> Result<LeaderGeometry, LeaderError> {
    if bytes.len() > MAX_LEADER_RECORD_BYTES || bytes.len() < 16 {
        return Err(LeaderError::InvalidRecord);
    }
    let payload_len = bytes.len() - 4;
    let payload = bytes.get(..payload_len).ok_or(LeaderError::InvalidRecord)?;
    let crc_bytes: [u8; 4] = bytes
        .get(payload_len..)
        .ok_or(LeaderError::InvalidRecord)?
        .try_into()
        .map_err(|_| LeaderError::InvalidRecord)?;
    let expected_crc = u32::from_le_bytes(crc_bytes);
    if crc32(payload) != expected_crc {
        return Err(LeaderError::InvalidRecord);
    }

    let mut r = Reader {
        bytes: payload,
        offset: 0,
    };
    let magic = r.take(8)?;
    if magic != LEADER_RECORD_MAGIC {
        return Err(LeaderError::InvalidRecord);
    }
    let version = r.read_u32()?;
    if version != LEADER_RECORD_VERSION {
        return Err(LeaderError::InvalidRecord);
    }

    let plane = LeaderPlane {
        origin: r.read_point3()?,
        x_axis: r.read_point3()?,
        y_axis: r.read_point3()?,
        z_axis: r.read_point3()?,
    };
    let style_name = r.read_str(MAX_STYLE_NAME_BYTES)?;
    let font_name = r.read_str(MAX_STYLE_NAME_BYTES)?;
    let text_height = r.read_f64()?;
    let text_gap = r.read_f64()?;
    let arrow_size = r.read_f64()?;
    let arrow_type = ArrowType::from_tag(r.read_u8()?).ok_or(LeaderError::InvalidRecord)?;
    let landing_mode = LandingMode::from_tag(r.read_u8()?).ok_or(LeaderError::InvalidRecord)?;
    let landing_length = r.read_f64()?;

    let style = LeaderStyle {
        style_name,
        font_name,
        text_height,
        text_gap,
        arrow_size,
        arrow_type,
        landing_mode,
        landing_length,
    };

    let point_count = r.read_u32()? as usize;
    if point_count < 2 {
        return Err(LeaderError::TooFewPoints);
    }
    if point_count > MAX_LEADER_POINTS {
        return Err(LeaderError::TooManyPoints);
    }
    let mut points = Vec::with_capacity(point_count);
    for _ in 0..point_count {
        points.push(r.read_point3()?);
    }

    let text = r.read_str(MAX_LEADER_TEXT_BYTES)?;
    if r.offset != payload.len() {
        return Err(LeaderError::InvalidRecord);
    }

    build_leader(&points, &text, plane, &style)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_leader_attachment_and_crc_round_trip() {
        let g = build_leader(
            &[[0.0, 0.0, 0.0], [10.0, 10.0, 0.0], [20.0, 10.0, 0.0]],
            "Unit",
            LeaderPlane::WORLD_TOP,
            &LeaderStyle {
                text_gap: 0.5,
                ..LeaderStyle::default()
            },
        )
        .expect("valid leader");
        assert_eq!(g.segments.len(), 2);
        assert_eq!(g.arrow_tip, [0.0, 0.0, 0.0]);
        assert!((g.text_attachment_point[0] - 20.5).abs() < 1e-12);
        assert!((g.text_attachment_point[1] - 10.0).abs() < 1e-12);
        let bytes = encode_leader_record_v1(&g).expect("encode");
        assert_eq!(decode_leader_record_v1(&bytes).expect("decode"), g);
    }
}
