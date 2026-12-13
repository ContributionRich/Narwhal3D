//! One `ON_NurbsCurve` object record, as rhino3dm's `curve.Encode()` writes it.
//!
//! The Rust adapters hand Rust a curve's knots and homogeneous control points. Reading
//! them through rhino3dm's `curve.Points` costs one pybind call per point and per
//! coordinate, so `narwhal3d/nurbs_data.py` asks openNURBS for the curve once, through
//! `curve.Encode()`, and passes the decoded bytes here. This module checks the whole
//! record and copies out its doubles. It allocates nothing and writes nothing until the
//! record has been accepted in full.
//!
//! The record is `ON_BinaryArchive::WriteObject` (opennurbs_archive.cpp and
//! opennurbs_3dm.h at eb92af3, the commit rhino3dm 8.35.0 pins) with 8-byte chunk
//! lengths (3dm >= 5). Every byte belongs to exactly one of these chunks:
//!
//! * `TCODE_OPENNURBS_CLASS`, whose length is the rest of the record;
//! * `TCODE_OPENNURBS_CLASS_UUID`, length 20: `ON_NurbsCurve`'s class id and its CRC-32;
//! * `TCODE_OPENNURBS_CLASS_DATA`: the `ON_NurbsCurve::Write` payload and its CRC-32;
//! * `TCODE_OPENNURBS_CLASS_END`, a short chunk whose value is 0.
//!
//! The payload (opennurbs_nurbscurve.cpp) is chunk version 1.0 or 1.1, dim, is_rat,
//! order, cv_count, two reserved zeros, a placeholder bounding box, the knot count and
//! knots, the CV count and CVs, and from version 1.1 the SubD-friendly bool. A record
//! that differs anywhere (another class, user data chunks, a 2-D curve, a bad CRC,
//! trailing or missing bytes) is not recognised, and Python reads the curve point by
//! point instead. The doubles are copied bit for bit, so they are the same bits
//! `Knots.ToList()` and `Points` return.
//!
//! `read_polyline` reads an `ON_PolylineCurve` record in the same framing, for the
//! curve/curve intersection (`curvex`), which needs the curve's parameters `m_t`:
//! rhino3dm exposes the points but not the parameters. Its payload
//! (opennurbs_polylinecurve.cpp, `ON_PolylineCurve::Write`) is chunk version 1.0, the
//! point array (an int count and 3 doubles per point), the parameter array (an int count
//! and the doubles) and `m_dim`. Only a 3-D curve with as many parameters as points is
//! recognised.
//!
//! `read_line` and `read_polycurve` read an `ON_LineCurve` and an `ON_PolyCurve` record in
//! the same framing, for the PolyCurve sampler (`line_samples`). A polycurve record holds
//! each segment as a whole nested record, which the segment's own reader checks.

use std::mem::align_of;

const ERR_NULL: i32 = -1;
const ERR_SIZE: i32 = -3;
/// A well-formed call whose bytes are not a record this module reads.
const NOT_RECOGNISED: i32 = 1;

const TCODE_CLASS: u32 = 0x0002_7FFA;
const TCODE_CLASS_UUID: u32 = 0x0002_FFFB;
const TCODE_CLASS_DATA: u32 = 0x0002_FFFC;
const TCODE_CLASS_END: u32 = 0x8002_7FFF;
const TCODE_CLASS_USERDATA: u32 = 0x0002_7FFD;
/// 4ED7D4DD-E947-11d3-BFE5-0010830122F0, as the archive stores it.
const NURBS_CURVE_UUID: [u8; 16] = [
    0xdd, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
/// 4ED7D4E6-E947-11d3-BFE5-0010830122F0, as the archive stores it.
const POLYLINE_CURVE_UUID: [u8; 16] = [
    0xe6, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
/// 4ED7D4DB-E947-11d3-BFE5-0010830122F0, as the archive stores it.
pub(crate) const LINE_CURVE_UUID: [u8; 16] = [
    0xdb, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
/// 4ED7D4E0-E947-11d3-BFE5-0010830122F0, as the archive stores it.
const POLY_CURVE_UUID: [u8; 16] = [
    0xe0, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
/// 4ED7D4DE-E947-11d3-BFE5-0010830122F0, as the archive stores it.
const NURBS_SURFACE_UUID: [u8; 16] = [
    0xde, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
/// The largest surface record read: control points in all. 4M, so a default OffsetSrf that
/// the retired Python route refined to ~2.7M control points (a 21 x 32 cubic, six rounds)
/// still offsets to the tolerance.
pub const MAX_SURFACE_CVS: usize = 1 << 22;
const HEADER: usize = 12; // uint32 typecode + int64 length

/// A recognised record: the curve's shape and the raw little-endian doubles.
#[derive(Debug, PartialEq)]
pub struct Record<'a> {
    pub order: usize,
    pub rational: bool,
    pub knot_count: usize,
    pub cv_count: usize,
    knots: &'a [u8],
    cvs: &'a [u8],
    /// `m_dim`: 3, or 2 for [`read_dim2`].
    dim: usize,
}

impl Record<'_> {
    /// Homogeneous control points, 4 doubles each (`w` is 1.0 on a non-rational curve).
    pub fn cv_doubles(&self) -> usize {
        4 * self.cv_count
    }

    /// Copy the knots to `knots[..knot_count]` and the homogeneous control points to
    /// `cvs[..cv_doubles()]`. A 2-D curve's points get z = 0, as `ChangeDimension(3)` gives
    /// them (the weight moves to the fourth place).
    pub(crate) fn write(&self, knots: &mut [f64], cvs: &mut [f64]) {
        for (k, b) in knots.iter_mut().zip(self.knots.chunks_exact(8)) {
            *k = f64::from_le_bytes(b.try_into().unwrap());
        }
        let size = self.dim + usize::from(self.rational);
        for (cv, b) in cvs.chunks_exact_mut(4).zip(self.cvs.chunks_exact(8 * size)) {
            let mut d = [0.0f64; 4];
            for (v, c) in d.iter_mut().zip(b.chunks_exact(8)) {
                *v = f64::from_le_bytes(c.try_into().unwrap());
            }
            cv[..self.dim].copy_from_slice(&d[..self.dim]);
            if self.dim == 2 {
                cv[2] = 0.0;
            }
            cv[3] = if self.rational { d[self.dim] } else { 1.0 };
        }
    }
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// `ON_CRC32(0, ...)`: zlib's CRC-32.
pub(crate) fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        CRC_TABLE[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8)
    })
}

/// Bounds-checked little-endian reads over the record.
struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let out = self.data.get(self.at..end)?;
        self.at = end;
        Some(out)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.bytes(1)?[0])
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?))
    }

    fn i32(&mut self) -> Option<i32> {
        Some(i32::from_le_bytes(self.bytes(4)?.try_into().ok()?))
    }

    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }

    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }

    /// A non-negative ON int as a count.
    fn count(&mut self) -> Option<usize> {
        usize::try_from(self.i32()?).ok()
    }

    /// A chunk header with typecode `tcode`; its non-negative length.
    fn chunk(&mut self, tcode: u32) -> Option<usize> {
        if self.u32()? != tcode {
            return None;
        }
        usize::try_from(self.i64()?).ok()
    }

    /// The body of a CRC chunk, `length` bytes ending in the CRC-32 of the rest.
    fn crc_body(&mut self, length: usize) -> Option<&'a [u8]> {
        let (data, crc) = self.body_and_crc(length)?;
        (crc32(data) == crc).then_some(data)
    }

    /// A CRC chunk's body, `length` bytes, split into the data and its stored CRC-32,
    /// unchecked.
    fn body_and_crc(&mut self, length: usize) -> Option<(&'a [u8], u32)> {
        let body = self.bytes(length)?;
        let (data, crc) = body.split_at(body.len().checked_sub(4)?);
        Some((data, u32::from_le_bytes(crc.try_into().ok()?)))
    }

    fn done(&self) -> bool {
        self.at == self.data.len()
    }
}

/// The curve in one encoded record, or None for anything this does not recognise.
pub fn read(data: &[u8]) -> Option<Record<'_>> {
    read_payload(class_payload(data, &NURBS_CURVE_UUID)?, 3)
}

/// The 2-D curve (an extrusion profile) in one encoded `ON_NurbsCurve` record, or None.
pub(crate) fn read_dim2(data: &[u8]) -> Option<Record<'_>> {
    read_payload(class_payload(data, &NURBS_CURVE_UUID)?, 2)
}

/// The checked `TCODE_OPENNURBS_CLASS_DATA` payload of a whole record of class `uuid`.
pub(crate) fn class_payload<'a>(data: &'a [u8], uuid: &[u8; 16]) -> Option<&'a [u8]> {
    let (payload, crc) = class_payload_and_crc(data, uuid)?;
    (crc32(payload) == crc).then_some(payload)
}

/// The record without its `TCODE_OPENNURBS_CLASS_USERDATA` chunks (user data never changes
/// how the object evaluates), framed as `WriteObject` frames a record without user data; the
/// record itself when it has none, or None when the framing is not a class record's. The
/// class readers check the rest.
pub(crate) fn without_user_data(data: &[u8]) -> Option<std::borrow::Cow<'_, [u8]>> {
    let header = |at: usize| -> Option<(u32, usize)> {
        let h = data.get(at..at.checked_add(HEADER)?)?;
        let tcode = u32::from_le_bytes(h[..4].try_into().ok()?);
        let len = usize::try_from(i64::from_le_bytes(h[4..].try_into().ok()?)).ok()?;
        Some((tcode, len))
    };
    let (tcode, len) = header(0)?;
    if tcode != TCODE_CLASS || len != data.len().checked_sub(HEADER)? {
        return None;
    }
    // The class id chunk and the class data chunk.
    let mut at = HEADER;
    for _ in 0..2 {
        at = at.checked_add(HEADER)?.checked_add(header(at)?.1)?;
    }
    let kept = at;
    while let Some((TCODE_CLASS_USERDATA, len)) = header(at) {
        at = at.checked_add(HEADER)?.checked_add(len)?;
    }
    if at == kept {
        return Some(std::borrow::Cow::Borrowed(data));
    }
    let end = data.get(at..)?;
    if header(at)?.0 != TCODE_CLASS_END {
        return None;
    }
    let mut out = Vec::with_capacity(kept + end.len());
    out.extend_from_slice(&TCODE_CLASS.to_le_bytes());
    out.extend_from_slice(&((kept - HEADER + end.len()) as i64).to_le_bytes());
    out.extend_from_slice(&data[HEADER..kept]);
    out.extend_from_slice(end);
    Some(std::borrow::Cow::Owned(out))
}

/// The `TCODE_OPENNURBS_CLASS_DATA` payload of a whole record of class `uuid` and the CRC-32
/// stored after it, which the caller checks.
pub(crate) fn class_payload_and_crc<'a>(
    data: &'a [u8],
    uuid: &[u8; 16],
) -> Option<(&'a [u8], u32)> {
    let mut r = Cursor { data, at: 0 };
    if r.chunk(TCODE_CLASS)? != data.len().checked_sub(HEADER)? {
        return None;
    }
    let length = r.chunk(TCODE_CLASS_UUID)?;
    if length != 20 || r.crc_body(length)? != uuid {
        return None;
    }
    let length = r.chunk(TCODE_CLASS_DATA)?;
    let payload = r.body_and_crc(length)?;
    if r.chunk(TCODE_CLASS_END)? != 0 || !r.done() {
        return None;
    }
    Some(payload)
}

/// A recognised `ON_PolylineCurve` record: its points and parameters, raw little-endian.
#[derive(Debug, PartialEq)]
pub struct PolylineRecord<'a> {
    pub point_count: usize,
    points: &'a [u8],
    params: &'a [u8],
}

impl PolylineRecord<'_> {
    /// `m_pline` as `[x, y, z]` and `m_t`, bit for bit.
    pub(crate) fn arrays(&self) -> (Vec<[f64; 3]>, Vec<f64>) {
        let double = |b: &[u8]| f64::from_le_bytes(b.try_into().unwrap());
        let points = self
            .points
            .chunks_exact(24)
            .map(|p| [double(&p[..8]), double(&p[8..16]), double(&p[16..])])
            .collect();
        let params = self.params.chunks_exact(8).map(double).collect();
        (points, params)
    }
}

/// The polyline in one encoded `ON_PolylineCurve` record, or None for anything this does
/// not recognise.
pub fn read_polyline(data: &[u8]) -> Option<PolylineRecord<'_>> {
    read_polyline_dim(data, 3)
}

/// [`read_polyline`] of a curve whose `m_dim` is `dim` (2 for an extrusion profile; its
/// points are stored with z all the same).
pub(crate) fn read_polyline_dim(data: &[u8], dim: i32) -> Option<PolylineRecord<'_>> {
    let mut p = Cursor {
        data: class_payload(data, &POLYLINE_CURVE_UUID)?,
        at: 0,
    };
    if p.u8()? != 0x10 {
        return None;
    }
    let point_count = p.count()?;
    let points = p.bytes(point_count.checked_mul(24)?)?;
    if p.count()? != point_count {
        return None;
    }
    let params = p.bytes(point_count.checked_mul(8)?)?;
    if p.i32()? != dim || !p.done() {
        return None;
    }
    Some(PolylineRecord {
        point_count,
        points,
        params,
    })
}

/// A recognised `ON_LineCurve` record: `m_line` (`from`, then `to`) and `m_t`, bit for bit.
#[derive(Debug, PartialEq)]
pub struct LineRecord {
    pub line: [f64; 6],
    pub domain: (f64, f64),
}

/// The line in one encoded `ON_LineCurve` record, or None for anything this does not
/// recognise. The payload (opennurbs_linecurve.cpp, `ON_LineCurve::Write`) is chunk
/// version 1.0, `m_line` (6 doubles), `m_t` (2 doubles) and `m_dim`, which must be 3.
pub fn read_line(data: &[u8]) -> Option<LineRecord> {
    read_line_dim(data, 3)
}

/// [`read_line`] of a curve whose `m_dim` is `dim` (2 for an extrusion profile).
pub(crate) fn read_line_dim(data: &[u8], dim: i32) -> Option<LineRecord> {
    let mut p = Cursor {
        data: class_payload(data, &LINE_CURVE_UUID)?,
        at: 0,
    };
    if p.u8()? != 0x10 {
        return None;
    }
    let mut values = [0.0; 8];
    for v in &mut values {
        *v = f64::from_le_bytes(p.bytes(8)?.try_into().ok()?);
    }
    if p.i32()? != dim || !p.done() {
        return None;
    }
    Some(LineRecord {
        line: values[..6].try_into().unwrap(),
        domain: (values[6], values[7]),
    })
}

/// A recognised `ON_PolyCurve` record: `m_t` and each segment's own encoded record.
#[derive(Debug, PartialEq)]
pub struct PolyCurveRecord<'a> {
    params: &'a [u8],
    pub segments: Vec<&'a [u8]>,
}

impl PolyCurveRecord<'_> {
    /// `m_t`, bit for bit: one more value than there are segments.
    pub(crate) fn params(&self) -> Vec<f64> {
        self.params
            .chunks_exact(8)
            .map(|b| f64::from_le_bytes(b.try_into().unwrap()))
            .collect()
    }
}

/// The polycurve in one encoded `ON_PolyCurve` record, or None for anything this does not
/// recognise. The payload (opennurbs_polycurve.cpp, `ON_PolyCurve::Write`) is chunk version
/// 1.0, the segment count, two reserved zeros, a placeholder bounding box, `m_t` (an int
/// count, one more than the segments, and the doubles) and then each segment as a whole
/// `WriteObject` record, framed as the outer one. The payload's CRC-32 covers only the bytes
/// before the segment records. Only the segments' outer chunk headers are checked here; each
/// segment record goes to its own class's reader.
pub fn read_polycurve(data: &[u8]) -> Option<PolyCurveRecord<'_>> {
    let (payload, crc) = class_payload_and_crc(data, &POLY_CURVE_UUID)?;
    let mut p = Cursor {
        data: payload,
        at: 0,
    };
    if p.u8()? != 0x10 {
        return None;
    }
    let count = p.count()?;
    if count == 0 || p.i32()? != 0 || p.i32()? != 0 {
        return None;
    }
    p.bytes(48)?; // the placeholder bounding box
    if p.count()? != count.checked_add(1)? {
        return None;
    }
    let params = p.bytes((count + 1).checked_mul(8)?)?;
    // Every segment record takes at least a chunk header, so this bounds the allocation
    // by the payload rather than by the count it claims.
    if count > (payload.len() - p.at) / HEADER {
        return None;
    }
    // `UpdateCRC` adds a byte only to the innermost open chunk's CRC, and chunk headers to
    // none (opennurbs_archive.cpp), so the stored CRC covers the bytes before the segment
    // records; each segment record carries its own CRCs.
    if crc32(&payload[..p.at]) != crc {
        return None;
    }
    let mut segments = Vec::with_capacity(count);
    for _ in 0..count {
        let start = p.at;
        let length = p.chunk(TCODE_CLASS)?;
        p.bytes(length)?;
        segments.push(&payload[start..p.at]);
    }
    p.done().then_some(PolyCurveRecord { params, segments })
}

/// C5DBB560-60E6-11D3-BFE4-0010830122F0 (`ON_Brep`), as the archive stores it.
const BREP_UUID: [u8; 16] = [
    0xc5, 0xdb, 0xb5, 0x60, 0x60, 0xe6, 0xd3, 0x11, 0xbf, 0xe4, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
/// C1DBB560-60E6-11D3-BFE4-0010830122F0 (`ON_BrepEdge`), as the archive stores it.
const BREP_EDGE_UUID: [u8; 16] = [
    0xc1, 0xdb, 0xb5, 0x60, 0x60, 0xe6, 0xd3, 0x11, 0xbf, 0xe4, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
/// `TCODE_ANONYMOUS_CHUNK`: a long chunk whose last 4 bytes are a CRC-32.
const TCODE_ANONYMOUS: u32 = 0x4000_8000;

/// The proxy of one encoded `ON_BrepEdge` record (`ON_BrepEdge::Write`, opennurbs_brep_io.cpp):
/// the brep's 3-D curve it evaluates, whether it runs backwards, `ProxyCurveDomain()` (the
/// part of that curve it uses) and its own `Domain()`.
#[derive(Debug, PartialEq)]
pub(crate) struct BrepEdgeRecord {
    pub(crate) c3i: usize,
    pub(crate) reversed: bool,
    pub(crate) real_domain: (f64, f64),
    pub(crate) domain: (f64, f64),
}

/// The edge in one encoded `ON_BrepEdge` record, or None. The payload is `m_edge_index`,
/// `m_c3i`, the reversed flag, `ProxyCurveDomain()`, `m_vi[2]`, `m_ti` (a count and the
/// ints), `m_tolerance` and `Domain()` (written by every archive version 3 and later).
pub(crate) fn read_brep_edge(data: &[u8]) -> Option<BrepEdgeRecord> {
    let data = without_user_data(data)?;
    let payload = class_payload(&data, &BREP_EDGE_UUID)?;
    let mut p = Cursor {
        data: payload,
        at: 0,
    };
    p.i32()?; // m_edge_index
    let c3i = p.count()?;
    let reversed = match p.i32()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let real_domain = (p.f64()?, p.f64()?);
    p.i32()?;
    p.i32()?; // m_vi
    let trims = p.count()?;
    p.bytes(trims.checked_mul(4)?)?; // m_ti
    p.f64()?; // m_tolerance
    let domain = (p.f64()?, p.f64()?);
    let finite = [real_domain.0, real_domain.1, domain.0, domain.1]
        .iter()
        .all(|v| v.is_finite());
    (p.done() && finite && real_domain.0 < real_domain.1 && domain.0 < domain.1).then_some(
        BrepEdgeRecord {
            c3i,
            reversed,
            real_domain,
            domain,
        },
    )
}

/// The whole encoded record of `m_C3[index]` in one encoded `ON_Brep` record, or None. The
/// payload (`ON_Brep::Write`) is chunk version 3.x and then `m_C2` and `m_C3`, each an
/// `ON_CurveArray::Write` anonymous chunk: version 1.0, the count, and per curve a 1 and its
/// `WriteObject` record (or a 0 for a null curve), then the chunk's CRC-32 of those direct
/// bytes. Only the two curve arrays are read; the curve record goes to its own class's
/// reader, which checks its own CRCs.
pub(crate) fn brep_curve3(data: &[u8], index: usize) -> Option<Vec<u8>> {
    // The brep's user data follows its class data; it never changes how an edge evaluates.
    let data = without_user_data(data)?;
    let (payload, _) = class_payload_and_crc(&data, &BREP_UUID)?;
    let mut p = Cursor {
        data: payload,
        at: 0,
    };
    if p.u8()? >> 4 != 3 {
        return None;
    }
    let skip = p.chunk(TCODE_ANONYMOUS)?; // m_C2
    p.bytes(skip)?;
    let length = p.chunk(TCODE_ANONYMOUS)?;
    let body = p.bytes(length)?;
    let (body, crc) = body.split_at(body.len().checked_sub(4)?);
    let mut c = Cursor { data: body, at: 0 };
    let mut direct = Vec::with_capacity(5);
    if c.u8()? != 0x10 {
        return None;
    }
    let count = c.count()?;
    direct.push(0x10);
    direct.extend_from_slice(&(count as i32).to_le_bytes());
    // Every entry takes at least its 4-byte flag, so this bounds the work by the chunk.
    if count > body.len() / 4 {
        return None;
    }
    let mut found = None;
    for i in 0..count {
        let flag = c.i32()?;
        direct.extend_from_slice(&flag.to_le_bytes());
        match flag {
            0 => {}
            1 => {
                let start = c.at;
                let length = c.chunk(TCODE_CLASS)?;
                c.bytes(length)?;
                if i == index {
                    found = Some(body[start..c.at].to_vec());
                }
            }
            _ => return None,
        }
    }
    let crc = u32::from_le_bytes(crc.try_into().ok()?);
    (c.done() && crc32(&direct) == crc).then_some(found?)
}

/// `ON_NurbsCurve::Write`'s payload, every byte of it.
fn read_payload(payload: &[u8], want_dim: i32) -> Option<Record<'_>> {
    let mut p = Cursor {
        data: payload,
        at: 0,
    };
    let version = p.u8()?;
    if version != 0x10 && version != 0x11 {
        return None;
    }
    let (dim, is_rat) = (p.i32()?, p.i32()?);
    let (order, cv_count) = (p.count()?, p.count()?);
    if dim != want_dim || !(is_rat == 0 || is_rat == 1) || order < 2 || cv_count < order {
        return None;
    }
    if p.i32()? != 0 || p.i32()? != 0 {
        return None; // the reserved legacy flags
    }
    p.bytes(48)?; // the placeholder bounding box
    let knot_count = p.count()?;
    if knot_count != order.checked_add(cv_count)?.checked_sub(2)? {
        return None;
    }
    let knots = p.bytes(knot_count.checked_mul(8)?)?;
    if p.count()? != cv_count {
        return None;
    }
    let rational = is_rat == 1;
    let size = dim as usize + usize::from(rational);
    let cvs = p.bytes(cv_count.checked_mul(8 * size)?)?;
    if version == 0x11 && p.u8()? > 1 {
        return None; // the SubD-friendly bool
    }
    p.done().then_some(Record {
        order,
        rational,
        knot_count,
        cv_count,
        knots,
        cvs,
        dim: dim as usize,
    })
}

/// A recognised 3-D `ON_NurbsSurface` record, as `ON_NurbsSurface::Write` (chunk version
/// 1.0) stores it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SurfaceRecord {
    pub rational: bool,
    pub order: [usize; 2],
    pub count: [usize; 2],
    /// openNURBS knots in each direction: `count + order - 2`.
    pub knots: [Vec<f64>; 2],
    /// Control points `(i, j)` at `(i * count[1] + j) * size`, `size` 4 (homogeneous) when
    /// rational and 3 otherwise.
    pub cvs: Vec<f64>,
}

/// The surface in one encoded `ON_NurbsSurface` record, or None for anything this does not
/// recognise.
pub(crate) fn read_surface(data: &[u8]) -> Option<SurfaceRecord> {
    let payload = class_payload(data, &NURBS_SURFACE_UUID)?;
    let mut p = Cursor {
        data: payload,
        at: 0,
    };
    if p.u8()? != 0x10 {
        return None;
    }
    let (dim, is_rat) = (p.i32()?, p.i32()?);
    let order = [p.count()?, p.count()?];
    let count = [p.count()?, p.count()?];
    if dim != 3 || !(is_rat == 0 || is_rat == 1) {
        return None;
    }
    if (0..2).any(|d| !(2..=crate::nearest::MAX_ORDER).contains(&order[d]) || count[d] < order[d]) {
        return None;
    }
    let total = count[0].checked_mul(count[1])?;
    if total > MAX_SURFACE_CVS {
        return None;
    }
    if p.i32()? != 0 || p.i32()? != 0 {
        return None; // the reserved fields
    }
    p.bytes(48)?; // the placeholder bounding box
    let mut knots: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
    for d in 0..2 {
        let n = p.count()?;
        if n != count[d] + order[d] - 2 {
            return None;
        }
        let raw = p.bytes(n.checked_mul(8)?)?;
        knots[d] = raw
            .chunks_exact(8)
            .map(|b| f64::from_le_bytes(b.try_into().unwrap()))
            .collect();
    }
    if p.count()? != total {
        return None;
    }
    let rational = is_rat == 1;
    let size = if rational { 4 } else { 3 };
    let raw = p.bytes(total.checked_mul(8 * size)?)?;
    let cvs = raw
        .chunks_exact(8)
        .map(|b| f64::from_le_bytes(b.try_into().unwrap()))
        .collect();
    p.done().then_some(SurfaceRecord {
        rational,
        order,
        count,
        knots,
        cvs,
    })
}

/// A 3-D `ON_NurbsSurface` record as `ON_NurbsSurface::Write` and `WriteObject` frame it:
/// what `CommonObject.Decode` reads back as a `NurbsSurface`.
pub(crate) fn surface_record(surface: &SurfaceRecord) -> Vec<u8> {
    let mut body = vec![0x10];
    let s = surface;
    for v in [
        3,
        i32::from(s.rational),
        s.order[0] as i32,
        s.order[1] as i32,
        s.count[0] as i32,
        s.count[1] as i32,
        0,
        0,
    ] {
        body.extend(v.to_le_bytes());
    }
    body.extend(
        [1.0f64, 0.0, 0.0, -1.0, 0.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes()),
    );
    for k in &s.knots {
        body.extend((k.len() as i32).to_le_bytes());
        body.extend(k.iter().flat_map(|v| v.to_le_bytes()));
    }
    body.extend(((s.count[0] * s.count[1]) as i32).to_le_bytes());
    body.extend(s.cvs.iter().flat_map(|v| v.to_le_bytes()));
    body.extend(crc32(&body).to_le_bytes());
    framed(&NURBS_SURFACE_UUID, &body)
}

/// Read one encoded `ON_NurbsCurve` record into caller buffers.
///
/// `data`/`len` is the record (`base64.b64decode(curve.Encode()["data"])`). On success
/// returns 0, writes `shape = [order, rational, knot_count, cv_count]`, the knots to
/// `knots[..knot_count]` and the homogeneous control points to `cvs[..4 * cv_count]`.
/// Returns 1, writing nothing, for a record this does not recognise; -3, writing only
/// `shape`, when a buffer is too small; -1 for a null `shape` or an invalid span.
///
/// # Safety
///
/// `data` must reference `len` readable bytes, `knots`/`cvs` `knot_capacity`/
/// `cv_capacity` writable doubles, and `shape` four writable `usize`s.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_nurbs_curve_record(
    data: *const u8,
    len: usize,
    knots: *mut f64,
    knot_capacity: usize,
    cvs: *mut f64,
    cv_capacity: usize,
    shape: *mut usize,
) -> i32 {
    if shape.is_null() || !(shape as usize).is_multiple_of(align_of::<usize>()) {
        return ERR_NULL;
    }
    let Some(data) = (unsafe { crate::checked_slice(data, len) }) else {
        return ERR_NULL;
    };
    let Some(record) = read(data) else {
        return NOT_RECOGNISED;
    };
    let values = [
        record.order,
        record.rational as usize,
        record.knot_count,
        record.cv_count,
    ];
    if record.knot_count > knot_capacity || record.cv_doubles() > cv_capacity {
        unsafe { std::ptr::copy_nonoverlapping(values.as_ptr(), shape, 4) };
        return ERR_SIZE;
    }
    let out_knots = unsafe { crate::checked_slice_mut(knots, record.knot_count) };
    let out_cvs = unsafe { crate::checked_slice_mut(cvs, record.cv_doubles()) };
    let (Some(out_knots), Some(out_cvs)) = (out_knots, out_cvs) else {
        return ERR_NULL;
    };
    record.write(out_knots, out_cvs);
    unsafe { std::ptr::copy_nonoverlapping(values.as_ptr(), shape, 4) };
    0
}

/// A whole `WriteObject` record of class `uuid` around `body`, the class data chunk's bytes
/// with its CRC-32 already at the end.
pub(crate) fn framed(uuid: &[u8; 16], body: &[u8]) -> Vec<u8> {
    let chunk = |tcode: u32, bytes: &[u8]| {
        let mut out = tcode.to_le_bytes().to_vec();
        out.extend((bytes.len() as i64).to_le_bytes());
        out.extend(bytes);
        out
    };
    let mut id = uuid.to_vec();
    id.extend(crc32(uuid).to_le_bytes());
    let mut inner = chunk(TCODE_CLASS_UUID, &id);
    inner.extend(chunk(TCODE_CLASS_DATA, body));
    inner.extend(chunk(TCODE_CLASS_END, &[]));
    chunk(TCODE_CLASS, &inner)
}

/// An `ON_LineCurve` record as `ON_LineCurve::Write` and `WriteObject` frame it.
#[cfg(test)]
pub(crate) fn line_record(line: &[f64; 6], domain: (f64, f64)) -> Vec<u8> {
    let mut body = vec![0x10];
    body.extend(
        line.iter()
            .chain([&domain.0, &domain.1])
            .flat_map(|v| v.to_le_bytes()),
    );
    body.extend(3i32.to_le_bytes());
    body.extend(crc32(&body).to_le_bytes());
    framed(&LINE_CURVE_UUID, &body)
}

/// A non-rational 3-D `ON_NurbsCurve` record (chunk version 1.0) as `ON_NurbsCurve::Write`
/// and `WriteObject` frame it.
#[cfg(test)]
pub(crate) fn nurbs_record(order: usize, knots: &[f64], cvs: &[[f64; 3]]) -> Vec<u8> {
    let mut body = vec![0x10];
    for v in [3, 0, order as i32, cvs.len() as i32, 0, 0] {
        body.extend(v.to_le_bytes());
    }
    body.extend(
        [1.0f64, 0.0, 0.0, -1.0, 0.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes()),
    );
    body.extend((knots.len() as i32).to_le_bytes());
    body.extend(knots.iter().flat_map(|v| v.to_le_bytes()));
    body.extend((cvs.len() as i32).to_le_bytes());
    body.extend(cvs.iter().flatten().flat_map(|v| v.to_le_bytes()));
    body.extend(crc32(&body).to_le_bytes());
    framed(&NURBS_CURVE_UUID, &body)
}

/// An `ON_PolyCurve` record of `segments` (whole records) on `m_t` `params`, as
/// `ON_PolyCurve::Write` and `WriteObject` frame it: the stored CRC-32 covers the bytes
/// before the segment records.
#[cfg(test)]
pub(crate) fn polycurve_record(params: &[f64], segments: &[Vec<u8>]) -> Vec<u8> {
    let mut direct = vec![0x10];
    direct.extend((segments.len() as i32).to_le_bytes());
    direct.extend([0u8; 8]); // the reserved ints
                             // `ON_BoundingBox()`'s placeholder: min (1, 0, 0), max (-1, 0, 0)
    direct.extend(
        [1.0f64, 0.0, 0.0, -1.0, 0.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes()),
    );
    direct.extend((params.len() as i32).to_le_bytes());
    direct.extend(params.iter().flat_map(|v| v.to_le_bytes()));
    let mut body = direct.clone();
    body.extend(segments.concat());
    body.extend(crc32(&direct).to_le_bytes());
    framed(&POLY_CURVE_UUID, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Records written by rhino3dm 8.35.0's `curve.Encode()`, with the bits its per-point
    // `Knots.ToList()` / `Points` read gives (spike/test_nurbs_data.py checks the same on
    // live curves). The cubic carries -0.0 and a 1e-300 coordinate.
    // CUBIC: order 4, rational False, 7 knots, 5 CVs, 330 bytes
    const CUBIC_RECORD: &str = "fa7f02003e01000000000000fbff02001400000000000000ddd4d74e47e9d311bfe50010830122f010f27870fcff0200060100000000000011030000000000000004000000050000000000000000000000000000000000f03f00000000000000000000000000000000000000000000f0bf0000000000000000000000000000000007000000000000000000008000000000000000000000000000000000000000000000f03f00000000000000400000000000000040000000000000004005000000000000000000008000000000000000000000000000000000000000000000f03f0000000000000840000000000000e03f0000000000000840000000000000f0bf59f3f8c21f6ea5010000000000001440000000000000004000000000000000000000000000001c40555555555555d53f00000000000000c00092372e48ff7f02800000000000000000";
    const CUBIC_KNOTS: [u64; 7] = [
        0x8000000000000000,
        0x0000000000000000,
        0x0000000000000000,
        0x3ff0000000000000,
        0x4000000000000000,
        0x4000000000000000,
        0x4000000000000000,
    ];
    const CUBIC_CVS: [u64; 20] = [
        0x8000000000000000,
        0x0000000000000000,
        0x0000000000000000,
        0x3ff0000000000000,
        0x3ff0000000000000,
        0x4008000000000000,
        0x3fe0000000000000,
        0x3ff0000000000000,
        0x4008000000000000,
        0xbff0000000000000,
        0x01a56e1fc2f8f359,
        0x3ff0000000000000,
        0x4014000000000000,
        0x4000000000000000,
        0x0000000000000000,
        0x3ff0000000000000,
        0x401c000000000000,
        0x3fd5555555555555,
        0xc000000000000000,
        0x3ff0000000000000,
    ];
    // CIRCLE: order 3, rational True, 10 knots, 9 CVs, 522 bytes
    const CIRCLE_RECORD: &str = "fa7f0200fe01000000000000fbff02001400000000000000ddd4d74e47e9d311bfe50010830122f010f27870fcff0200c60100000000000011030000000100000003000000090000000000000000000000000000000000f03f00000000000000000000000000000000000000000000f0bf000000000000000000000000000000000a00000000000000000000000000000000000000182d4454fb21f93f182d4454fb21f93f182d4454fb210940182d4454fb210940d221337f7cd91240d221337f7cd91240182d4454fb211940182d4454fb21194009000000000000000000184000000000000000400000000000000840000000000000f03fd96cdfcc76f810405254af998acc1340d96cdfcc76f80040cc3b7f669ea0e63f000000000000f03f0000000000001c400000000000000840000000000000f03fcc3b7f669ea006c05254af998acc1340d96cdfcc76f80040cc3b7f669ea0e63f00000000000010c000000000000000400000000000000840000000000000f03fcc3b7f669ea006c0d96cdfcc76f800c0d96cdfcc76f80040cc3b7f669ea0e63f000000000000f03f00000000000008c00000000000000840000000000000f03fd96cdfcc76f81040d96cdfcc76f800c0d96cdfcc76f80040cc3b7f669ea0e63f000000000000184000000000000000400000000000000840000000000000f03f009bfbc7bdff7f02800000000000000000";
    const CIRCLE_KNOTS: [u64; 10] = [
        0x0000000000000000,
        0x0000000000000000,
        0x3ff921fb54442d18,
        0x3ff921fb54442d18,
        0x400921fb54442d18,
        0x400921fb54442d18,
        0x4012d97c7f3321d2,
        0x4012d97c7f3321d2,
        0x401921fb54442d18,
        0x401921fb54442d18,
    ];
    const CIRCLE_CVS: [u64; 36] = [
        0x4018000000000000,
        0x4000000000000000,
        0x4008000000000000,
        0x3ff0000000000000,
        0x4010f876ccdf6cd9,
        0x4013cc8a99af5452,
        0x4000f876ccdf6cd9,
        0x3fe6a09e667f3bcc,
        0x3ff0000000000000,
        0x401c000000000000,
        0x4008000000000000,
        0x3ff0000000000000,
        0xc006a09e667f3bcc,
        0x4013cc8a99af5452,
        0x4000f876ccdf6cd9,
        0x3fe6a09e667f3bcc,
        0xc010000000000000,
        0x4000000000000000,
        0x4008000000000000,
        0x3ff0000000000000,
        0xc006a09e667f3bcc,
        0xc000f876ccdf6cd9,
        0x4000f876ccdf6cd9,
        0x3fe6a09e667f3bcc,
        0x3ff0000000000000,
        0xc008000000000000,
        0x4008000000000000,
        0x3ff0000000000000,
        0x4010f876ccdf6cd9,
        0xc000f876ccdf6cd9,
        0x4000f876ccdf6cd9,
        0x3fe6a09e667f3bcc,
        0x4018000000000000,
        0x4000000000000000,
        0x4008000000000000,
        0x3ff0000000000000,
    ];

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn fixtures() -> [(Vec<u8>, &'static [u64], &'static [u64]); 2] {
        [
            (unhex(CUBIC_RECORD), &CUBIC_KNOTS, &CUBIC_CVS),
            (unhex(CIRCLE_RECORD), &CIRCLE_KNOTS, &CIRCLE_CVS),
        ]
    }

    fn chunk(tcode: u32, body: &[u8], crc: bool) -> Vec<u8> {
        let length = body.len() + if crc { 4 } else { 0 };
        let mut out = tcode.to_le_bytes().to_vec();
        out.extend((length as i64).to_le_bytes());
        out.extend(body);
        if crc {
            out.extend(crc32(body).to_le_bytes());
        }
        out
    }

    /// A record around `payload`, framed and checksummed as `WriteObject` frames it.
    fn build(payload: &[u8]) -> Vec<u8> {
        let mut inner = chunk(TCODE_CLASS_UUID, &NURBS_CURVE_UUID, true);
        inner.extend(chunk(TCODE_CLASS_DATA, payload, true));
        inner.extend(TCODE_CLASS_END.to_le_bytes());
        inner.extend(0i64.to_le_bytes());
        chunk(TCODE_CLASS, &inner, false)
    }

    fn payload(record: &[u8]) -> Vec<u8> {
        let length = i64::from_le_bytes(record[48..56].try_into().unwrap()) as usize;
        record[56..56 + length - 4].to_vec()
    }

    /// `(status, shape, knots, cvs)` of one export call, buffers sized the way
    /// nurbs_data.py sizes them from the record length and pre-filled with a sentinel.
    fn call(data: &[u8]) -> (i32, [usize; 4], Vec<f64>, Vec<f64>) {
        let mut shape = [7usize; 4];
        let mut knots = vec![-9.0; data.len() / 8];
        let mut cvs = vec![-9.0; data.len() / 6];
        let status = unsafe {
            narwhal_pure_core_nurbs_curve_record(
                data.as_ptr(),
                data.len(),
                knots.as_mut_ptr(),
                knots.len(),
                cvs.as_mut_ptr(),
                cvs.len(),
                shape.as_mut_ptr(),
            )
        };
        (status, shape, knots, cvs)
    }

    fn untouched(got: &(i32, [usize; 4], Vec<f64>, Vec<f64>)) -> bool {
        got.1 == [7; 4] && got.2.iter().chain(&got.3).all(|&v| v == -9.0)
    }

    #[test]
    fn a_record_gives_the_per_point_bits() {
        for (record, knots, cvs) in fixtures() {
            let (status, shape, got_knots, got_cvs) = call(&record);
            assert_eq!(status, 0);
            assert_eq!(shape[2..], [knots.len(), cvs.len() / 4]);
            let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&got_knots[..knots.len()]), knots);
            assert_eq!(bits(&got_cvs[..cvs.len()]), cvs);
            assert!(got_knots[knots.len()..].iter().all(|&v| v == -9.0));
            assert!(got_cvs[cvs.len()..].iter().all(|&v| v == -9.0));
        }
        assert_eq!(call(&unhex(CUBIC_RECORD)).1, [4, 0, 7, 5]);
        assert_eq!(call(&unhex(CIRCLE_RECORD)).1, [3, 1, 10, 9]);
    }

    #[test]
    fn the_builder_frames_a_record_as_rhino3dm_does() {
        for (record, _, _) in fixtures() {
            assert_eq!(build(&payload(&record)), record);
        }
    }

    #[test]
    fn the_outer_record_boundary_is_exact() {
        for (record, _, _) in fixtures() {
            let mut zero_length = record.clone();
            zero_length[4..12].copy_from_slice(&0i64.to_le_bytes());
            let mut extra = record.clone();
            extra.extend(b"extra");
            let mut longer = record.clone(); // an outer length that covers the extra bytes
            longer.extend(b"extra");
            let n = (longer.len() - HEADER) as i64;
            longer[4..12].copy_from_slice(&n.to_le_bytes());
            let mut end_value = record.clone();
            let at = record.len() - 8;
            end_value[at..].copy_from_slice(&1i64.to_le_bytes());
            for bad in [
                zero_length,
                extra,
                longer,
                end_value,
                record[..record.len() - 4].to_vec(),
                record[..record.len() - 12].to_vec(), // no class-end chunk
            ] {
                assert_eq!(read(&bad), None);
                let got = call(&bad);
                assert_eq!(got.0, NOT_RECOGNISED);
                assert!(untouched(&got));
            }
        }
    }

    #[test]
    fn every_prefix_and_every_changed_byte_is_refused() {
        for (record, _, _) in fixtures() {
            for n in 0..record.len() {
                assert_eq!(read(&record[..n]), None, "prefix {n}");
            }
            for i in 0..record.len() {
                for flip in [0x01u8, 0x80, 0xFF] {
                    let mut bad = record.clone();
                    bad[i] ^= flip;
                    assert_eq!(read(&bad), None, "byte {i} ^ {flip:#x}");
                }
            }
        }
    }

    #[test]
    fn a_checksummed_payload_that_differs_is_refused() {
        let base = payload(&unhex(CUBIC_RECORD));
        assert!(read(&build(&base)).is_some());
        let set = |at: usize, bytes: &[u8]| {
            let mut p = base.clone();
            p[at..at + bytes.len()].copy_from_slice(bytes);
            p
        };
        let int = |v: i32| v.to_le_bytes();
        let cv_count_at = 77 + 8 * 7;
        let mut trailing = base.clone();
        trailing.push(0);
        let cases = [
            ("chunk version 2.0", set(0, &[0x20])),
            ("chunk version 1.2", set(0, &[0x12])),
            ("dimension 2", set(1, &int(2))),
            ("is_rat 2", set(5, &int(2))),
            ("order 1", set(9, &int(1))),
            ("cv_count below order", set(13, &int(3))),
            ("cv_count -1", set(13, &int(-1))),
            ("reserved flag 1", set(17, &int(1))),
            ("reserved flag 2", set(21, &int(1))),
            ("a knot count off by one", set(73, &int(8))),
            ("a negative knot count", set(73, &int(-7))),
            ("a CV count off by one", set(cv_count_at, &int(6))),
            ("a CV count of i32::MAX", set(cv_count_at, &int(i32::MAX))),
            ("SubD-friendly bool 2", set(base.len() - 1, &[2])),
            ("a trailing payload byte", trailing),
            (
                "no SubD-friendly bool in a 1.1 chunk",
                base[..base.len() - 1].to_vec(),
            ),
        ];
        for (name, p) in cases {
            assert_eq!(read(&build(&p)), None, "{name}");
        }
        // A 1.0 chunk has no SubD-friendly bool: that reads, with the same doubles.
        let mut v10 = base[..base.len() - 1].to_vec();
        v10[0] = 0x10;
        let (old, new) = (call(&unhex(CUBIC_RECORD)), call(&build(&v10)));
        assert_eq!((new.0, new.1), (0, old.1));
        assert_eq!(new.2[..7], old.2[..7]);
        assert_eq!(new.3[..20], old.3[..20]);
        let mut v10_with_bool = base.clone();
        v10_with_bool[0] = 0x10;
        assert_eq!(read(&build(&v10_with_bool)), None);
    }

    #[test]
    fn another_class_or_user_data_is_refused() {
        let record = unhex(CIRCLE_RECORD);
        let mut uuid = NURBS_CURVE_UUID;
        uuid[0] ^= 1;
        let mut inner = chunk(TCODE_CLASS_UUID, &uuid, true);
        inner.extend(chunk(TCODE_CLASS_DATA, &payload(&record), true));
        inner.extend(TCODE_CLASS_END.to_le_bytes());
        inner.extend(0i64.to_le_bytes());
        assert_eq!(read(&chunk(TCODE_CLASS, &inner, false)), None);
        // A TCODE_OPENNURBS_CLASS_USERDATA chunk between the data and the end.
        let mut inner = chunk(TCODE_CLASS_UUID, &NURBS_CURVE_UUID, true);
        inner.extend(chunk(TCODE_CLASS_DATA, &payload(&record), true));
        inner.extend(chunk(0x0002_7FFD, &[0x21, 0, 0, 0], false));
        inner.extend(TCODE_CLASS_END.to_le_bytes());
        inner.extend(0i64.to_le_bytes());
        assert_eq!(read(&chunk(TCODE_CLASS, &inner, false)), None);
    }

    #[test]
    fn refusals_at_the_abi_write_nothing() {
        let record = unhex(CIRCLE_RECORD);
        let mut shape = [7usize; 4];
        let mut knots = [-9.0; 10];
        let mut cvs = [-9.0; 36];
        let p = record.as_ptr();
        let n = record.len();
        let (k, c, s) = (knots.as_mut_ptr(), cvs.as_mut_ptr(), shape.as_mut_ptr());
        unsafe {
            assert_eq!(
                narwhal_pure_core_nurbs_curve_record(p, n, k, 10, c, 36, std::ptr::null_mut()),
                ERR_NULL
            );
            let misaligned = (s as *mut u8).add(1).cast::<usize>();
            assert_eq!(
                narwhal_pure_core_nurbs_curve_record(p, n, k, 10, c, 36, misaligned),
                ERR_NULL
            );
            assert_eq!(
                narwhal_pure_core_nurbs_curve_record(std::ptr::null(), n, k, 10, c, 36, s),
                ERR_NULL
            );
            assert_eq!(
                narwhal_pure_core_nurbs_curve_record(std::ptr::null(), 0, k, 10, c, 36, s),
                NOT_RECOGNISED
            );
            assert_eq!(
                narwhal_pure_core_nurbs_curve_record(p, n, std::ptr::null_mut(), 10, c, 36, s),
                ERR_NULL
            );
            assert_eq!(
                narwhal_pure_core_nurbs_curve_record(p, n, k, 10, std::ptr::null_mut(), 36, s),
                ERR_NULL
            );
        }
        assert_eq!(shape, [7; 4]);
        assert!(knots.iter().chain(&cvs).all(|&v| v == -9.0));
        unsafe {
            assert_eq!(
                narwhal_pure_core_nurbs_curve_record(p, n, k, 9, c, 36, s),
                ERR_SIZE
            );
            assert_eq!(shape, [3, 1, 10, 9]);
            assert_eq!(
                narwhal_pure_core_nurbs_curve_record(p, n, k, 10, c, 35, s),
                ERR_SIZE
            );
        }
        assert!(knots.iter().chain(&cvs).all(|&v| v == -9.0));
        assert_eq!(
            unsafe { narwhal_pure_core_nurbs_curve_record(p, n, k, 10, c, 36, s) },
            0
        );
    }

    // POLYLINE: rhino3dm 8.35.0's `PolylineCurve([(0,0,0), (1,2,3), (-0.0,5,1e-300)])
    // .Encode()`, 181 bytes; its parameters are 0, 1, 2.
    const POLYLINE_RECORD: &str = "fa7f0200a900000000000000fbff02001400000000000000e6d4d74e47e9d311bfe50010830122f04e9cbbdbfcff020071000000000000001003000000000000000000000000000000000000000000000000000000000000000000f03f000000000000004000000000000008400000000000000080000000000000144059f3f8c21f6ea501030000000000000000000000000000000000f03f000000000000004003000000731184daff7f02800000000000000000";
    const POLYLINE_POINTS: [[u64; 3]; 3] = [
        [0, 0, 0],
        [0x3ff0000000000000, 0x4000000000000000, 0x4008000000000000],
        [0x8000000000000000, 0x4014000000000000, 0x01a56e1fc2f8f359],
    ];
    const POLYLINE_PARAMS: [u64; 3] = [0, 0x3ff0000000000000, 0x4000000000000000];

    fn build_class(uuid: &[u8; 16], payload: &[u8]) -> Vec<u8> {
        let mut inner = chunk(TCODE_CLASS_UUID, uuid, true);
        inner.extend(chunk(TCODE_CLASS_DATA, payload, true));
        inner.extend(TCODE_CLASS_END.to_le_bytes());
        inner.extend(0i64.to_le_bytes());
        chunk(TCODE_CLASS, &inner, false)
    }

    fn polyline_bits(data: &[u8]) -> Option<(Vec<[u64; 3]>, Vec<u64>)> {
        let (points, params) = read_polyline(data)?.arrays();
        Some((
            points.iter().map(|p| p.map(f64::to_bits)).collect(),
            params.iter().map(|t| t.to_bits()).collect(),
        ))
    }

    #[test]
    fn a_polyline_record_gives_its_points_and_parameters() {
        let record = unhex(POLYLINE_RECORD);
        assert_eq!(read_polyline(&record).unwrap().point_count, 3);
        assert_eq!(
            polyline_bits(&record),
            Some((POLYLINE_POINTS.to_vec(), POLYLINE_PARAMS.to_vec()))
        );
        assert_eq!(build_class(&POLYLINE_CURVE_UUID, &payload(&record)), record);
        // each class is read only by its own reader
        assert_eq!(read(&record), None);
        for (nurbs, _, _) in fixtures() {
            assert_eq!(read_polyline(&nurbs), None);
        }
    }

    #[test]
    fn a_polyline_record_that_differs_is_refused() {
        let record = unhex(POLYLINE_RECORD);
        for n in 0..record.len() {
            assert_eq!(read_polyline(&record[..n]), None, "prefix {n}");
        }
        for i in 0..record.len() {
            for flip in [0x01u8, 0x80, 0xFF] {
                let mut bad = record.clone();
                bad[i] ^= flip;
                assert_eq!(read_polyline(&bad), None, "byte {i} ^ {flip:#x}");
            }
        }
        let base = payload(&record);
        let set = |at: usize, bytes: &[u8]| {
            let mut p = base.clone();
            p[at..at + bytes.len()].copy_from_slice(bytes);
            p
        };
        let int = |v: i32| v.to_le_bytes();
        let params_at = 5 + 24 * 3;
        let mut trailing = base.clone();
        trailing.push(0);
        let cases = [
            ("chunk version 1.1", set(0, &[0x11])),
            ("chunk version 2.0", set(0, &[0x20])),
            ("a point count off by one", set(1, &int(2))),
            ("a negative point count", set(1, &int(-3))),
            ("a point count of i32::MAX", set(1, &int(i32::MAX))),
            ("fewer parameters than points", set(params_at, &int(2))),
            ("more parameters than points", set(params_at, &int(4))),
            ("dimension 2", set(base.len() - 4, &int(2))),
            ("a trailing payload byte", trailing),
            ("no dimension", base[..base.len() - 4].to_vec()),
        ];
        for (name, p) in cases {
            assert_eq!(
                read_polyline(&build_class(&POLYLINE_CURVE_UUID, &p)),
                None,
                "{name}"
            );
        }
        assert!(read_polyline(&build_class(&POLYLINE_CURVE_UUID, &base)).is_some());
        // An empty polyline frames correctly and reads; `curvex` refuses fewer than 2 points.
        let mut empty = vec![0x10];
        empty.extend(int(0));
        empty.extend(int(0));
        empty.extend(int(3));
        assert_eq!(
            read_polyline(&build_class(&POLYLINE_CURVE_UUID, &empty)).map(|r| r.point_count),
            Some(0)
        );
    }

    /// A small deterministic generator for the malformed-record sweep.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 11
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    #[test]
    fn malformed_records_are_refused_without_a_panic() {
        // Raw corruption, and checksummed payloads with corrupted counts, so the sweep
        // reaches the payload reader. Buffers are sized from the record length alone, as
        // nurbs_data.py sizes them: that must always be enough.
        let mut rng = Lcg(20261118);
        let mut answered = 0;
        for round in 0..20000 {
            let (record, _, _) = &fixtures()[round % 2];
            let data = if rng.below(2) == 0 {
                let mut d = record.clone();
                for _ in 0..1 + rng.below(4) {
                    match rng.below(3) {
                        0 => d.truncate(rng.below(d.len() + 1)),
                        1 => d.extend((0..rng.below(64)).map(|_| rng.next() as u8)),
                        _ if !d.is_empty() => {
                            let i = rng.below(d.len());
                            d[i] = rng.next() as u8;
                        }
                        _ => {}
                    }
                }
                d
            } else {
                let mut p = payload(record);
                let at = [1, 5, 9, 13, 17, 73, 77 + 8 * (rng.below(12))][rng.below(7)];
                if at + 4 <= p.len() {
                    let v = [0, 1, 2, 3, -1, i32::MAX, i32::MIN, rng.next() as i32][rng.below(8)];
                    p[at..at + 4].copy_from_slice(&v.to_le_bytes());
                }
                if rng.below(4) == 0 {
                    p.truncate(rng.below(p.len() + 1));
                }
                build(&p)
            };
            let got = call(&data);
            match got.0 {
                0 => {
                    let [order, rational, knot_count, cv_count] = got.1;
                    assert!(order >= 2 && cv_count >= order && rational <= 1);
                    assert_eq!(knot_count, order + cv_count - 2);
                    answered += 1;
                }
                NOT_RECOGNISED => assert!(untouched(&got)),
                status => panic!("status {status} for a {}-byte record", data.len()),
            }
        }
        assert!(answered > 0, "the sweep reaches an accepted record");
    }

    #[test]
    fn malformed_polyline_records_are_refused_without_a_panic() {
        let record = unhex(POLYLINE_RECORD);
        let mut rng = Lcg(20261121);
        let mut answered = 0;
        for _ in 0..20000 {
            let mut p = payload(&record);
            let at = [1, 5 + 24 * 3, p.len() - 4][rng.below(3)];
            let v = [0, 1, 2, 3, 4, -1, i32::MAX, i32::MIN, rng.next() as i32][rng.below(9)];
            p[at..at + 4].copy_from_slice(&v.to_le_bytes());
            match rng.below(4) {
                0 => p.truncate(rng.below(p.len() + 1)),
                1 => p.extend((0..rng.below(64)).map(|_| rng.next() as u8)),
                _ => {}
            }
            if let Some(r) = read_polyline(&build_class(&POLYLINE_CURVE_UUID, &p)) {
                let (points, params) = r.arrays();
                assert_eq!((points.len(), params.len()), (r.point_count, r.point_count));
                answered += 1;
            }
        }
        assert!(answered > 0, "the sweep reaches an accepted record");
    }

    // rhino3dm 8.35.0: a LineCurve from (0.1, -0.0, 3) to (7, 0.25, -1) on [-2.5, 4.75], then a
    // PolylineCurve (7, 0.25, -1), (9.5, 2, -0.0), (12, -1, 0.5), appended to a PolyCurve.
    // `LINE_SEGMENT` and `POLYLINE_SEGMENT` are the segments' own `Encode()` records.
    const LINE_SEGMENT: &str = "fa7f02008100000000000000fbff02001400000000000000dbd4d74e47e9d311bfe50010830122f0f49be923fcff02004900000000000000109a9999999999b93f000000000000008000000000000008400000000000001c40000000000000d03f000000000000f0bf00000000000004c00000000000001340030000006df2a0abff7f02800000000000000000";
    const POLYLINE_SEGMENT: &str = "fa7f0200a900000000000000fbff02001400000000000000e6d4d74e47e9d311bfe50010830122f04e9cbbdbfcff0200710000000000000010030000000000000000001c40000000000000d03f000000000000f0bf0000000000002340000000000000004000000000000000800000000000002840000000000000f0bf000000000000e03f030000000000000000000000000000000000f03f0000000000000040030000002ff72955ff7f02800000000000000000";
    const POLYCURVE_RECORD: &str = "fa7f0200d701000000000000fbff02001400000000000000e0d4d74e47e9d311bfe50010830122f0aaf52a88fcff02009f0100000000000010020000000000000000000000000000000000f03f00000000000000000000000000000000000000000000f0bf000000000000000000000000000000000300000000000000000004c000000000000013400000000000001b40fa7f02008100000000000000fbff02001400000000000000dbd4d74e47e9d311bfe50010830122f0f49be923fcff02004900000000000000109a9999999999b93f000000000000008000000000000008400000000000001c40000000000000d03f000000000000f0bf00000000000004c00000000000001340030000006df2a0abff7f02800000000000000000fa7f0200a900000000000000fbff02001400000000000000e6d4d74e47e9d311bfe50010830122f04e9cbbdbfcff0200710000000000000010030000000000000000001c40000000000000d03f000000000000f0bf0000000000002340000000000000004000000000000000800000000000002840000000000000f0bf000000000000e03f030000000000000000000000000000000000f03f0000000000000040030000002ff72955ff7f02800000000000000000ebdf900cff7f02800000000000000000";
    const LINE_BITS: [u64; 6] = [
        0x3fb999999999999a,
        0x8000000000000000,
        0x4008000000000000,
        0x401c000000000000,
        0x3fd0000000000000,
        0xbff0000000000000,
    ];
    const POLYCURVE_PARAMS: [u64; 3] = [0xc004000000000000, 0x4013000000000000, 0x401b000000000000];

    #[test]
    fn a_line_record_gives_its_line_and_domain() {
        let record = unhex(LINE_SEGMENT);
        let line = read_line(&record).unwrap();
        assert_eq!(line.line.map(f64::to_bits), LINE_BITS);
        assert_eq!(line.domain, (-2.5, 4.75));
        let built = line_record(&line.line, line.domain);
        assert_eq!(built, record, "the builder frames a line as rhino3dm does");
        assert_eq!(read(&record), None);
        assert_eq!(read_polyline(&record), None);
        assert_eq!(read_polycurve(&record), None);
        for n in 0..record.len() {
            assert_eq!(read_line(&record[..n]), None, "prefix {n}");
        }
        for i in 0..record.len() {
            let mut bad = record.clone();
            bad[i] ^= 0x01;
            assert_eq!(read_line(&bad), None, "byte {i}");
        }
        // dimension 2, and a trailing payload byte
        let p = payload(&record);
        let mut flat = p.clone();
        flat[p.len() - 4] = 2;
        let mut trailing = p.clone();
        trailing.push(0);
        for bad in [flat, trailing] {
            let mut body = bad.clone();
            body.extend(crc32(&bad).to_le_bytes());
            assert_eq!(read_line(&framed(&LINE_CURVE_UUID, &body)), None);
        }
    }

    #[test]
    fn a_polycurve_record_gives_its_parameters_and_segment_records() {
        let record = unhex(POLYCURVE_RECORD);
        let segments = [unhex(LINE_SEGMENT), unhex(POLYLINE_SEGMENT)];
        let r = read_polycurve(&record).unwrap();
        assert_eq!(
            r.params().iter().map(|t| t.to_bits()).collect::<Vec<_>>(),
            POLYCURVE_PARAMS
        );
        assert_eq!(r.segments, [&segments[0][..], &segments[1][..]]);
        let params = r.params();
        assert_eq!(
            polycurve_record(&params, &segments),
            record,
            "the builder frames it as rhino3dm does"
        );
        for (nurbs, _, _) in fixtures() {
            assert_eq!(read_polycurve(&nurbs), None);
        }
    }

    #[test]
    fn the_polycurve_crc_covers_only_the_bytes_before_the_segments() {
        // `UpdateCRC` adds bytes to the innermost open chunk only: a CRC over the whole
        // payload, segments included, is not the one rhino3dm writes.
        let record = unhex(POLYCURVE_RECORD);
        let body_len = i64::from_le_bytes(record[48..56].try_into().unwrap()) as usize;
        let mut body = record[56..56 + body_len - 4].to_vec();
        body.extend(crc32(&body.clone()).to_le_bytes());
        assert_eq!(read_polycurve(&framed(&POLY_CURVE_UUID, &body)), None);
        for n in 0..record.len() {
            assert_eq!(read_polycurve(&record[..n]), None, "prefix {n}");
        }
        // every byte before the segment records, and every chunk header, is checked here;
        // the segments' own bytes are their readers' to check
        let first_segment = 56 + 1 + 12 + 48 + 4 + 8 * 3;
        for i in (0..first_segment).chain(record.len() - 16..record.len()) {
            for flip in [0x01u8, 0x80] {
                let mut bad = record.clone();
                bad[i] ^= flip;
                assert_eq!(read_polycurve(&bad), None, "byte {i} ^ {flip:#x}");
            }
        }
    }

    #[test]
    fn a_polycurve_record_that_differs_is_refused() {
        let segments = vec![unhex(LINE_SEGMENT), unhex(POLYLINE_SEGMENT)];
        let params = [-2.5, 4.75, 6.75];
        let base = polycurve_record(&params, &segments);
        assert!(read_polycurve(&base).is_some());
        // (byte offset in the payload, replacement)
        let int = |v: i32| v.to_le_bytes().to_vec();
        let cases: [(&str, usize, Vec<u8>); 7] = [
            ("chunk version 1.1", 0, vec![0x11]),
            ("one segment fewer", 1, int(1)),
            ("one segment more", 1, int(3)),
            ("a negative count", 1, int(-1)),
            ("reserved1 set", 5, int(1)),
            ("reserved2 set", 9, int(1)),
            ("m_t one short", 61, int(2)),
        ];
        for (name, at, bytes) in cases {
            let mut direct = payload_direct(&base);
            direct[at..at + bytes.len()].copy_from_slice(&bytes);
            assert_eq!(read_polycurve(&reframe(&direct, &segments)), None, "{name}");
        }
        assert_eq!(
            read_polycurve(&polycurve_record(&[0.0], &[])),
            None,
            "no segments"
        );
        let mut extra = segments.clone();
        extra.push(vec![0; 4]);
        assert_eq!(
            read_polycurve(&reframe(&payload_direct(&base), &extra)),
            None,
            "trailing bytes"
        );
        let mut short = segments.clone();
        short[1].pop();
        assert_eq!(
            read_polycurve(&reframe(&payload_direct(&base), &short)),
            None,
            "a cut segment"
        );
        // a count that claims more segments than the payload can hold allocates nothing
        let mut huge = payload_direct(&base);
        huge[1..5].copy_from_slice(&int(i32::MAX));
        let len_at = 61;
        let mut params_huge = huge[..len_at].to_vec();
        params_huge.extend(int(i32::MAX)); // m_t count, never reached
        assert_eq!(read_polycurve(&reframe(&params_huge, &[])), None);
    }

    /// The bytes a polycurve record's CRC covers (version through `m_t`).
    fn payload_direct(record: &[u8]) -> Vec<u8> {
        let count = i32::from_le_bytes(record[57..61].try_into().unwrap()) as usize;
        record[56..56 + 1 + 12 + 48 + 4 + 8 * (count + 1)].to_vec()
    }

    /// A polycurve record of `direct` bytes and `segments`, with a CRC over `direct`.
    fn reframe(direct: &[u8], segments: &[Vec<u8>]) -> Vec<u8> {
        let mut body = direct.to_vec();
        body.extend(segments.concat());
        body.extend(crc32(direct).to_le_bytes());
        framed(&POLY_CURVE_UUID, &body)
    }
}
