//! Versioned little-endian cage record and content hash.
//!
//! Record: `NSCG`, u16 version, then the vertex, edge and face slot tables.
//! Each table is a u32 slot count and per slot: u32 generation, u8 live, and
//! when live the payload (vertex: 3 x f64, u8 pinned; edge: 2 x u32 vertex,
//! u8 crease; face: u32 n, n x u32 vertex). Dead slots are kept so component
//! ids survive a save and reload.
//!
//! The content hash covers geometry and topology only, not ids.

use std::collections::BTreeMap;
use std::fmt;

use sha2::{Digest, Sha256};

use crate::cage::{Cage, CageError, Edge, Face, Vertex};
use crate::slots::Slots;

const MAGIC: &[u8; 4] = b"NSCG";
pub const CODEC_VERSION: u16 = 1;

pub type ContentHash = [u8; 32];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    NotACageRecord,
    UnsupportedVersion(u16),
    Truncated,
    TrailingBytes,
    Invalid(&'static str),
    Cage(CageError),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotACageRecord => write!(f, "not a SubD cage record"),
            Self::UnsupportedVersion(v) => {
                write!(f, "SubD cage record version {v} is not supported")
            }
            Self::Truncated => write!(f, "SubD cage record is truncated"),
            Self::TrailingBytes => write!(f, "SubD cage record has trailing bytes"),
            Self::Invalid(what) => write!(f, "invalid SubD cage record: {what}"),
            Self::Cage(e) => write!(f, "invalid SubD cage record: {e}"),
        }
    }
}

impl std::error::Error for CodecError {}

impl From<CageError> for CodecError {
    fn from(e: CageError) -> Self {
        Self::Cage(e)
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn array<const N: usize>(&mut self) -> Result<[u8; N], CodecError> {
        let (head, tail) = self
            .0
            .split_first_chunk::<N>()
            .ok_or(CodecError::Truncated)?;
        self.0 = tail;
        Ok(*head)
    }

    fn u8(&mut self) -> Result<u8, CodecError> {
        Ok(self.array::<1>()?[0])
    }

    fn flag(&mut self) -> Result<bool, CodecError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(CodecError::Invalid("flag byte is not 0 or 1")),
        }
    }

    fn u32(&mut self) -> Result<u32, CodecError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn f64(&mut self) -> Result<f64, CodecError> {
        Ok(f64::from_le_bytes(self.array()?))
    }

    /// Reads one slot table. The count is never used to preallocate.
    fn table<T>(
        &mut self,
        mut payload: impl FnMut(&mut Self) -> Result<T, CodecError>,
    ) -> Result<Slots<T>, CodecError> {
        let mut slots = Slots::default();
        for _ in 0..self.u32()? {
            let generation = self.u32()?;
            let value = if self.flag()? {
                Some(payload(self)?)
            } else {
                None
            };
            slots.push_recorded(generation, value);
        }
        Ok(slots)
    }
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_point(out: &mut Vec<u8>, point: [f64; 3]) {
    for c in point {
        out.extend_from_slice(&c.to_le_bytes());
    }
}

fn put_table<T>(out: &mut Vec<u8>, slots: &Slots<T>, mut payload: impl FnMut(&mut Vec<u8>, &T)) {
    put_u32(out, slots.records().len() as u32);
    for (generation, value) in slots.records() {
        put_u32(out, generation);
        out.push(u8::from(value.is_some()));
        if let Some(value) = value {
            payload(out, value);
        }
    }
}

impl Cage {
    /// Writes the record. An invalid cage is refused, so every record written
    /// can be read back.
    pub fn encode(&self) -> Result<Vec<u8>, CageError> {
        self.validate()?;
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&CODEC_VERSION.to_le_bytes());
        put_table(&mut out, &self.vertices, |out, v| {
            put_point(out, v.point);
            out.push(u8::from(v.corner));
        });
        put_table(&mut out, &self.edges, |out, e| {
            put_u32(out, e.ends[0]);
            put_u32(out, e.ends[1]);
            out.push(u8::from(e.crease));
        });
        put_table(&mut out, &self.faces, |out, f| {
            put_u32(out, f.vertices.len() as u32);
            for &v in &f.vertices {
                put_u32(out, v);
            }
        });
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut r = Reader(bytes);
        if r.array::<4>().ok().as_ref() != Some(MAGIC) {
            return Err(CodecError::NotACageRecord);
        }
        let version = u16::from_le_bytes(r.array()?);
        if version != CODEC_VERSION {
            return Err(CodecError::UnsupportedVersion(version));
        }
        let vertices = r.table(|r| {
            let point = [r.f64()?, r.f64()?, r.f64()?];
            if !point.iter().all(|c| c.is_finite()) {
                return Err(CageError::NonFinitePoint.into());
            }
            Ok(Vertex {
                point,
                corner: r.flag()?,
                edges: Vec::new(),
            })
        })?;
        let edges = r.table(|r| {
            Ok(Edge {
                ends: [r.u32()?, r.u32()?],
                crease: r.flag()?,
                uses: Vec::new(),
            })
        })?;
        let faces = r.table(|r| {
            let mut loop_vertices = Vec::new();
            for _ in 0..r.u32()? {
                loop_vertices.push(r.u32()?);
            }
            Ok(Face {
                vertices: loop_vertices,
                edges: Vec::new(),
            })
        })?;
        if !r.0.is_empty() {
            return Err(CodecError::TrailingBytes);
        }

        let mut cage = Cage {
            vertices,
            edges,
            faces: Slots::default(),
            by_pair: BTreeMap::new(),
        };
        let edge_ends: Vec<(u32, [u32; 2])> =
            cage.edges.iter().map(|(i, _, e)| (i, e.ends)).collect();
        for (index, [a, b]) in edge_ends {
            if a == b || cage.vertices.get(a).is_none() || cage.vertices.get(b).is_none() {
                return Err(CodecError::Invalid("edge ends are not two live vertices"));
            }
            if cage.by_pair.contains_key(&(a.min(b), a.max(b))) {
                return Err(CodecError::Invalid("two edges join the same vertices"));
            }
            cage.attach_edge(index);
        }
        // Faces go into their recorded slots one at a time, so that each is
        // checked against the ones before it.
        for (generation, face) in faces.records() {
            let Some(face) = face else {
                cage.faces.push_recorded(generation, None);
                continue;
            };
            let n = face.vertices.len();
            if face
                .vertices
                .iter()
                .any(|&v| cage.vertices.get(v).is_none())
            {
                return Err(CodecError::Invalid("face names a missing vertex"));
            }
            cage.check_loop(&face.vertices)?;
            let edges = (0..n)
                .map(|side| {
                    let (a, b) = (face.vertices[side], face.vertices[(side + 1) % n]);
                    cage.by_pair
                        .get(&(a.min(b), a.max(b)))
                        .copied()
                        .ok_or(CodecError::Invalid("face side has no edge record"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let index = cage.faces.records().len() as u32;
            cage.faces.push_recorded(
                generation,
                Some(Face {
                    vertices: face.vertices.clone(),
                    edges,
                }),
            );
            cage.link_face(index);
        }
        for (_, _, edge) in cage.edges.iter() {
            match edge.uses.len() {
                0 => return Err(CodecError::Invalid("edge belongs to no face")),
                1 if edge.crease => {
                    return Err(CodecError::Invalid("boundary edge carries a crease mark"))
                }
                _ => {}
            }
        }
        cage.validate()?;
        Ok(cage)
    }

    /// SHA-256 of the points, pins, face loops and crease marks. Components are
    /// numbered densely in slot order, so ids and dead slots do not count.
    pub fn content_hash(&self) -> ContentHash {
        let mut out = b"narwhal-subd-content-v1".to_vec();
        let mut dense = BTreeMap::new();
        put_u32(&mut out, self.vertex_count() as u32);
        for (index, _, v) in self.vertices.iter() {
            dense.insert(index, dense.len() as u32);
            put_point(&mut out, v.point);
            out.push(u8::from(v.corner));
        }
        put_u32(&mut out, self.face_count() as u32);
        for (_, _, f) in self.faces.iter() {
            put_u32(&mut out, f.vertices.len() as u32);
            for v in &f.vertices {
                put_u32(&mut out, dense[v]);
            }
        }
        let mut creases: Vec<(u32, u32)> = self
            .edges
            .iter()
            .filter(|(_, _, e)| e.crease)
            .map(|(_, _, e)| {
                let (a, b) = (dense[&e.ends[0]], dense[&e.ends[1]]);
                (a.min(b), a.max(b))
            })
            .collect();
        creases.sort_unstable();
        for (a, b) in creases {
            put_u32(&mut out, a);
            put_u32(&mut out, b);
        }
        Sha256::digest(&out).into()
    }
}
