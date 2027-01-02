//! SubD limit surface -> bicubic NURBS patches (the patch layer of ToNURBS).
//!
//! Every patch is a clamped, non-rational, degree 3 x 3 B-spline surface with
//! uniform interior knots. Where the limit is a finite B-spline it is
//! reproduced **exactly**; where it is not (at extraordinary vertices) the one
//! corner knot span touching the vertex is a named approximation,
//! [`EV_PATCH_APPROX`] (`subd_ev_patch_approx`), whose deviation from the limit
//! is measured and reported and which is never tagged exact.
//!
//! Construction (DERIVED from Catmull-Clark theory; openNURBS has no public
//! SubD -> brep to compare with, MEASURED in S3):
//!
//! 1. The cage is cut into rectangular *regions*: each level-0 quad (unpacked),
//!    or maximal rectangles of level-0 quads whose shared vertices are regular
//!    (packed), and one region per child quad of every n-gon face.
//! 2. A region is subdivided to a fine level. Every fine quad whose limit is a
//!    regular bicubic B-spline ([`crate::regular_patch`]) contributes its 16
//!    control points to one uniform control net; adjacent regular quads share
//!    rows, so the net is one C2 B-spline that is the limit exactly on them.
//! 3. The net is clamped at its ends (Boehm knot insertion). The only fine
//!    quads that are not regular are the four region corner quads whose corner
//!    vertex is extraordinary; their missing net point only feeds the clamped
//!    corner control point, which is set to the exact limit point of the
//!    vertex. Boundary rows next to it are fixed by exact data, so two regions
//!    sharing a side compute the same boundary curve (watertight by
//!    construction).
//! 4. `LocalG1` additionally inserts a knot half way into the corner span and
//!    projects the two boundary control points next to the vertex onto its
//!    limit tangent plane, making the patch G1 at the vertex.
//!
//! The approximated region is one fine quad, of size `1 / 2^levels` of a cage
//! face; `levels` grows until the measured deviation is within tolerance.
//! Deviation is measured on the corner quad subdivided [`SAMPLE_LEVELS`] more
//! times: every regular sub-quad is exact there and is sampled on a 5 x 5 grid
//! (the innermost sub-quad, whose corner equals the limit point exactly, is not
//! sampled; the figure is a sampled maximum, not a proven bound).
//!
//! Packing policy (OURS): greedy maximal rectangles of level-0 quads, seeded in
//! face order, grown first along `u` then along `v`. Region sides may meet in
//! T-junctions; assembling a brep from them is S7's job.

use std::collections::HashMap;
use std::fmt;

use crate::cage::{Cage, CageError, EdgeTag, FaceId, VertexId, VertexTag};
use crate::limit::{eval_bicubic, limit_points, regular_patch, LimitError, VertexLimit};
use crate::subdivide::{subdivide, SubdivideError};

type P3 = [f64; 3];

/// The name of the approximation used at extraordinary vertices.
pub const EV_PATCH_APPROX: &str = "subd_ev_patch_approx";

/// Extra subdivision levels used to measure the deviation of an EV corner.
pub const SAMPLE_LEVELS: u32 = 2;

/// Lowest refinement at extraordinary vertices: an n-gon child quad is then
/// 4 x 4 fine quads, so its two corner blocks never overlap.
pub const MIN_LEVELS: u32 = 2;

/// openNURBS / reference API `SubDToBrepOptions.ExtraordinaryVertexProcessOption`
/// (MEASURED, reference API docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvProcess {
    /// Patches as fitted; may not be G1 at the vertex, smallest deviation.
    None,
    /// Patches modified to be G1 at the vertex (reference API default).
    LocalG1,
    /// Not implemented yet.
    LocalG1x,
    /// Not implemented yet.
    LocalG1xx,
    /// Not implemented yet.
    LocalG2,
}

impl EvProcess {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::LocalG1 => "LocalG1",
            Self::LocalG1x => "LocalG1x",
            Self::LocalG1xx => "LocalG1xx",
            Self::LocalG2 => "LocalG2",
        }
    }
}

/// Conversion options. `Default` is the reference API `SubDToBrepOptions.Default`
/// (unpacked, LocalG1) with a 0.001 absolute tolerance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToNurbsOptions {
    pub packed: bool,
    pub ev_process: EvProcess,
    /// Largest allowed measured deviation at extraordinary vertices.
    pub tolerance: f64,
    /// Highest refinement tried (fine quads per cage face side = 2^(1+levels)).
    pub max_levels: u32,
}

impl Default for ToNurbsOptions {
    fn default() -> Self {
        Self {
            packed: false,
            ev_process: EvProcess::LocalG1,
            tolerance: 0.001,
            max_levels: 5,
        }
    }
}

/// A conversion refusal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToNurbsError {
    Cage(CageError),
    Subdivide(SubdivideError),
    Limit(LimitError),
    /// The extraordinary-vertex process is not implemented yet.
    NotImplemented(EvProcess),
    InvalidTolerance,
    EmptyCage,
    /// A fine quad inside a region (not at a region corner) is not regular.
    IrregularRegion {
        face: u32,
    },
    ToleranceNotMet {
        deviation: f64,
        tolerance: f64,
        levels: u32,
    },
}

impl fmt::Display for ToNurbsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Cage(e) => write!(f, "{e}"),
            Self::Subdivide(e) => write!(f, "{e}"),
            Self::Limit(e) => write!(f, "{e}"),
            Self::NotImplemented(p) => write!(
                f,
                "ToNURBS extraordinary vertex process {} is not implemented yet",
                p.name()
            ),
            Self::InvalidTolerance => write!(f, "ToNURBS tolerance must be finite and positive"),
            Self::EmptyCage => write!(f, "cannot convert an empty SubD cage"),
            Self::IrregularRegion { face } => write!(
                f,
                "SubD face {face} has an irregular limit away from a region corner"
            ),
            Self::ToleranceNotMet {
                deviation,
                tolerance,
                levels,
            } => write!(
                f,
                "{EV_PATCH_APPROX} deviation {deviation:e} exceeds tolerance {tolerance:e} \
                 at refinement {levels}"
            ),
        }
    }
}

impl std::error::Error for ToNurbsError {}

impl From<CageError> for ToNurbsError {
    fn from(e: CageError) -> Self {
        Self::Cage(e)
    }
}

impl From<SubdivideError> for ToNurbsError {
    fn from(e: SubdivideError) -> Self {
        Self::Subdivide(e)
    }
}

impl From<LimitError> for ToNurbsError {
    fn from(e: LimitError) -> Self {
        Self::Limit(e)
    }
}

/// Where a cage face sits in a patch: `face` (level 0), `child` (the n-gon
/// child quad index, `None` for a quad face), `rot` (the face vertex index at
/// the cell's `(0, 0)` corner; `u` runs towards the next face vertex) and the
/// cell's integer origin `at` in patch parameters (one cell = one unit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PatchCell {
    pub face: FaceId,
    pub child: Option<u32>,
    pub rot: u8,
    pub at: [u32; 2],
}

/// One clamped bicubic B-spline surface. `control[j * count[0] + i]`; knots
/// are full (end multiplicity 4); the domain is `[0, cells_u] x [0, cells_v]`.
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsPatch {
    pub cells: Vec<PatchCell>,
    pub knots: [Vec<f64>; 2],
    pub count: [usize; 2],
    pub control: Vec<P3>,
    /// True only when the whole patch equals the limit surface exactly.
    pub exact: bool,
    /// `Some(EV_PATCH_APPROX)` when a corner span is approximated.
    pub approximation: Option<&'static str>,
    /// Limit points of the approximated corners (patch corner index 0..4).
    pub ev_corners: Vec<(u8, P3)>,
    /// Measured (sampled) maximum deviation from the limit; 0 when exact.
    pub max_deviation: f64,
}

/// A whole conversion.
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsConversion {
    pub patches: Vec<NurbsPatch>,
    /// Refinement used at extraordinary vertices (0 when there are none).
    pub levels: u32,
    pub max_ev_deviation: f64,
}

/// The cage's limit surface as bicubic patches (see the module docs).
pub fn to_nurbs(cage: &Cage, options: &ToNurbsOptions) -> Result<NurbsConversion, ToNurbsError> {
    match options.ev_process {
        EvProcess::None | EvProcess::LocalG1 => {}
        other => return Err(ToNurbsError::NotImplemented(other)),
    }
    if !(options.tolerance.is_finite() && options.tolerance > 0.0) {
        return Err(ToNurbsError::InvalidTolerance);
    }
    if cage.face_count() == 0 {
        return Err(ToNurbsError::EmptyCage);
    }
    let mut levels = Levels::new(cage.clone());
    levels.ensure(1)?;
    let limits1 = limit_points(&levels.cages[1])?;
    let regions = regions(&levels, options.packed)?;
    let mut exact = Vec::new();
    let mut ev = Vec::new();
    for r in regions {
        match build(&mut levels, &r, 1, false, options, &limits1)? {
            Some(p) => exact.push((r, p)),
            None => ev.push(r),
        }
    }
    if ev.is_empty() {
        return Ok(NurbsConversion {
            patches: order(exact, Vec::new()),
            levels: 0,
            max_ev_deviation: 0.0,
        });
    }
    let mut last = (0.0, 0);
    for k in MIN_LEVELS..=options.max_levels.max(MIN_LEVELS) {
        let mut approx = Vec::new();
        let mut worst: f64 = 0.0;
        for r in &ev {
            let p = build(&mut levels, r, 1 + k, true, options, &limits1)?
                .expect("an approximated region always builds");
            worst = worst.max(p.max_deviation);
            approx.push((r.clone(), p));
        }
        if worst <= options.tolerance {
            return Ok(NurbsConversion {
                patches: order(exact, approx),
                levels: k,
                max_ev_deviation: worst,
            });
        }
        last = (worst, k);
    }
    Err(ToNurbsError::ToleranceNotMet {
        deviation: last.0,
        tolerance: options.tolerance,
        levels: last.1,
    })
}

/// Patches in region order.
fn order(a: Vec<(Region, NurbsPatch)>, b: Vec<(Region, NurbsPatch)>) -> Vec<NurbsPatch> {
    let mut all: Vec<_> = a.into_iter().chain(b).collect();
    all.sort_by_key(|(r, _)| r.seq);
    all.into_iter().map(|(_, p)| p).collect()
}

/// Evaluates a patch at `(u, v)` in its domain.
pub fn eval_patch(p: &NurbsPatch, u: f64, v: f64) -> P3 {
    let (su, bu) = basis(&p.knots[0], p.count[0], u);
    let (sv, bv) = basis(&p.knots[1], p.count[1], v);
    let mut out = [0.0; 3];
    for (b, wv) in bv.iter().enumerate() {
        for (a, wu) in bu.iter().enumerate() {
            let c = p.control[(sv - 3 + b) * p.count[0] + su - 3 + a];
            for k in 0..3 {
                out[k] += c[k] * wu * wv;
            }
        }
    }
    out
}

/// Knot span and the four non-zero cubic basis values (NURBS Book A2.2).
fn basis(knots: &[f64], count: usize, t: f64) -> (usize, [f64; 4]) {
    let mut span = 3;
    while span + 1 < count && knots[span + 1] <= t {
        span += 1;
    }
    let mut n = [1.0, 0.0, 0.0, 0.0];
    let (mut left, mut right) = ([0.0; 4], [0.0; 4]);
    for j in 1..4 {
        left[j] = t - knots[span + 1 - j];
        right[j] = knots[span + j] - t;
        let mut saved = 0.0;
        for r in 0..j {
            let tmp = n[r] / (right[r + 1] + left[j - r]);
            n[r] = saved + right[r + 1] * tmp;
            saved = left[j - r] * tmp;
        }
        n[j] = saved;
    }
    (span, n)
}

// ---------------------------------------------------------------- levels

/// A face at some level with the face-vertex index at its grid `(0, 0)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cell {
    face: FaceId,
    rot: usize,
}

struct Levels {
    cages: Vec<Cage>,
    faces: Vec<Vec<FaceId>>,
    rank: Vec<HashMap<FaceId, usize>>,
    /// First child rank of every face (children of a face are consecutive).
    offset: Vec<Vec<usize>>,
    vrank: Vec<HashMap<VertexId, usize>>,
    limits: HashMap<usize, Vec<VertexLimit>>,
}

impl Levels {
    fn new(cage: Cage) -> Self {
        let mut l = Self {
            cages: Vec::new(),
            faces: Vec::new(),
            rank: Vec::new(),
            offset: Vec::new(),
            vrank: Vec::new(),
            limits: HashMap::new(),
        };
        l.push(cage);
        l
    }

    fn push(&mut self, cage: Cage) {
        let faces: Vec<FaceId> = cage.face_ids().collect();
        let rank = faces.iter().enumerate().map(|(i, &f)| (f, i)).collect();
        let mut offset = Vec::with_capacity(faces.len());
        let mut at = 0;
        for &f in &faces {
            offset.push(at);
            at += cage.face_vertices(f).map(|v| v.len()).unwrap_or(0);
        }
        let vrank = cage.vertex_ids().enumerate().map(|(i, v)| (v, i)).collect();
        self.faces.push(faces);
        self.rank.push(rank);
        self.offset.push(offset);
        self.vrank.push(vrank);
        self.cages.push(cage);
    }

    fn ensure(&mut self, level: u32) -> Result<(), SubdivideError> {
        while self.cages.len() <= level as usize {
            let next = subdivide(self.cages.last().expect("level 0"))?;
            self.push(next);
        }
        Ok(())
    }

    /// Limit points of every vertex at `level` (computed once).
    fn limits_at(&mut self, level: usize) -> Result<(), LimitError> {
        if !self.limits.contains_key(&level) {
            let l = limit_points(&self.cages[level])?;
            self.limits.insert(level, l);
        }
        Ok(())
    }

    /// Child `r` of `face` at `level` (built at its corner `r`).
    fn child_face(&self, level: usize, face: FaceId, r: usize) -> FaceId {
        self.faces[level + 1][self.offset[level][self.rank[level][&face]] + r]
    }

    /// The child of a quad cell at grid corner `q` ((0,0), (1,0), (1,1), (0,1)).
    fn child(&self, level: usize, cell: Cell, q: usize) -> Cell {
        Cell {
            face: self.child_face(level, cell.face, (cell.rot + q) % 4),
            rot: (4 - q) % 4,
        }
    }

    /// `cell` refined `depth` levels: an `n x n` grid, `grid[y * n + x]`.
    fn descend(&self, level: usize, cell: Cell, depth: u32) -> Vec<Cell> {
        let mut grid = vec![cell];
        let mut n = 1;
        for d in 0..depth as usize {
            let mut next = vec![cell; 4 * n * n];
            for y in 0..n {
                for x in 0..n {
                    for (q, (dx, dy)) in [(0, 0), (1, 0), (1, 1), (0, 1)].into_iter().enumerate() {
                        next[(2 * y + dy) * 2 * n + 2 * x + dx] =
                            self.child(level + d, grid[y * n + x], q);
                    }
                }
            }
            grid = next;
            n *= 2;
        }
        grid
    }
}

/// Grid corner `k` of a cell as a cage vertex.
fn corner(cage: &Cage, cell: Cell, k: usize) -> Result<VertexId, CageError> {
    Ok(cage.face_vertices(cell.face)?[(cell.rot + k) % 4])
}

/// Face-local parameters of grid parameters `(s, t)` in a cell of rotation `rot`.
fn to_local(rot: usize, s: f64, t: f64, one: f64) -> (f64, f64) {
    let (mut a, mut b) = (s, t);
    for _ in 0..rot {
        (a, b) = (one - b, a);
    }
    (a, b)
}

/// The regular patch of a cell with control points in grid order.
fn grid_patch(cage: &Cage, cell: Cell) -> Result<Option<[P3; 16]>, LimitError> {
    let Some(local) = regular_patch(cage, cell.face)? else {
        return Ok(None);
    };
    let mut out = [[0.0; 3]; 16];
    for j in 0..4 {
        for i in 0..4 {
            let (a, b) = to_local(cell.rot, i as f64, j as f64, 3.0);
            out[4 * j + i] = local[4 * (b as usize) + a as usize];
        }
    }
    Ok(Some(out))
}

// --------------------------------------------------------------- regions

#[derive(Clone, Debug)]
struct Region {
    seq: usize,
    /// Base level (0: level-0 quads, 1: an n-gon child quad).
    base: usize,
    w: usize,
    h: usize,
    /// `cells[y * w + x]` at the base level.
    cells: Vec<Cell>,
    /// `(level-0 face, n-gon child)` of each cell.
    origin: Vec<(FaceId, Option<u32>)>,
}

/// The cell across grid side `k` (between corners `k` and `k + 1`), in the same
/// grid orientation, if it is a quad.
fn step(cage: &Cage, cell: Cell, k: usize) -> Result<Option<Cell>, CageError> {
    let a = corner(cage, cell, k)?;
    let b = corner(cage, cell, k + 1)?;
    let e = cage.edge_between(a, b).expect("cell side");
    let Some(g) = cage
        .edge_halfedges(e)?
        .into_iter()
        .map(|h| h.face)
        .find(|&g| g != cell.face)
    else {
        return Ok(None);
    };
    let vs = cage.face_vertices(g)?;
    if vs.len() != 4 {
        return Ok(None);
    }
    let ia = vs.iter().position(|&x| x == a).expect("a on g");
    let rot = (ia + 4 - (k + 3) % 4) % 4;
    if vs[(rot + (k + 2) % 4) % 4] != b {
        return Ok(None);
    }
    Ok(Some(Cell { face: g, rot }))
}

fn edge_crease(cage: &Cage, a: VertexId, b: VertexId) -> Result<bool, CageError> {
    let e = cage.edge_between(a, b).expect("edge");
    Ok(cage.edge_tag(e)? == EdgeTag::Crease)
}

/// A smooth vertex with four edges.
fn interior_ok(cage: &Cage, v: VertexId) -> Result<bool, CageError> {
    Ok(cage.vertex_tag(v)? == VertexTag::Smooth && cage.vertex_edges(v)?.len() == 4)
}

/// A vertex on a rectangle side between `p` and `q` (its side neighbours).
fn side_ok(cage: &Cage, v: VertexId, p: VertexId, q: VertexId) -> Result<bool, CageError> {
    if interior_ok(cage, v)? {
        return Ok(true);
    }
    Ok(cage.vertex_tag(v)? == VertexTag::Crease
        && edge_crease(cage, p, v)?
        && edge_crease(cage, v, q)?)
}

/// The `w x h` rectangle with `start` at its `(0, 0)`, if every cell is an
/// unused quad and every inner vertex and edge is regular.
fn rect(
    cage: &Cage,
    start: Cell,
    w: usize,
    h: usize,
    used: &[bool],
    rank: &HashMap<FaceId, usize>,
) -> Result<Option<Vec<Cell>>, CageError> {
    let mut cells = Vec::with_capacity(w * h);
    for y in 0..h {
        let mut c = if y == 0 {
            start
        } else {
            match step(cage, cells[(y - 1) * w], 2)? {
                Some(c) => c,
                None => return Ok(None),
            }
        };
        for x in 0..w {
            if x > 0 {
                c = match step(cage, c, 1)? {
                    Some(n) => n,
                    None => return Ok(None),
                };
            }
            if y > 0 && step(cage, cells[(y - 1) * w + x], 2)? != Some(c) {
                return Ok(None);
            }
            if used[rank[&c.face]] || cells.iter().any(|d: &Cell| d.face == c.face) {
                return Ok(None);
            }
            cells.push(c);
        }
    }
    // Grid vertex (i, j), 0 <= i <= w, 0 <= j <= h.
    let gv = |i: usize, j: usize| -> Result<VertexId, CageError> {
        let (x, y) = (i.min(w - 1), j.min(h - 1));
        let k = match (i > x, j > y) {
            (false, false) => 0,
            (true, false) => 1,
            (true, true) => 2,
            (false, true) => 3,
        };
        corner(cage, cells[y * w + x], k)
    };
    for j in 0..=h {
        for i in 0..=w {
            let on_u = i == 0 || i == w;
            let on_v = j == 0 || j == h;
            let v = gv(i, j)?;
            let ok = match (on_u, on_v) {
                (true, true) => true,
                // Four quads closed the grid walk and inner edges are smooth, so
                // an inner vertex is smooth and regular already.
                (false, false) => true,
                (false, true) => side_ok(cage, v, gv(i - 1, j)?, gv(i + 1, j)?)?,
                (true, false) => side_ok(cage, v, gv(i, j - 1)?, gv(i, j + 1)?)?,
            };
            if !ok {
                return Ok(None);
            }
            // Inner edges of the rectangle must be smooth.
            if i > 0 && !on_v && edge_crease(cage, gv(i - 1, j)?, v)? {
                return Ok(None);
            }
            if j > 0 && !on_u && edge_crease(cage, gv(i, j - 1)?, v)? {
                return Ok(None);
            }
        }
    }
    Ok(Some(cells))
}

fn regions(levels: &Levels, packed: bool) -> Result<Vec<Region>, CageError> {
    let cage = &levels.cages[0];
    let faces = &levels.faces[0];
    let rank = &levels.rank[0];
    let mut used = vec![false; faces.len()];
    let mut out = Vec::new();
    for (fi, &f) in faces.iter().enumerate() {
        if used[fi] {
            continue;
        }
        let n = cage.face_vertices(f)?.len();
        if n != 4 {
            used[fi] = true;
            for c in 0..n {
                out.push(Region {
                    seq: out.len(),
                    base: 1,
                    w: 1,
                    h: 1,
                    cells: vec![Cell {
                        face: levels.child_face(0, f, c),
                        rot: 0,
                    }],
                    origin: vec![(f, Some(c as u32))],
                });
            }
            continue;
        }
        let mut best = (vec![Cell { face: f, rot: 0 }], 1, 1);
        if packed {
            for rot in 0..4 {
                let mut start = Cell { face: f, rot };
                // Walk back to the rectangle's corner, then grow u, then v.
                for k in [3, 0] {
                    let mut guard = faces.len();
                    while guard > 0 {
                        guard -= 1;
                        let Some(prev) = step(cage, start, k)? else {
                            break;
                        };
                        let (w, h) = if k == 3 { (2, 1) } else { (1, 2) };
                        if rect(cage, prev, w, h, &used, rank)?.is_none() {
                            break;
                        }
                        start = prev;
                    }
                }
                let mut w = 1;
                while rect(cage, start, w + 1, 1, &used, rank)?.is_some() {
                    w += 1;
                }
                let mut h = 1;
                while rect(cage, start, w, h + 1, &used, rank)?.is_some() {
                    h += 1;
                }
                if w * h > best.1 * best.2 {
                    if let Some(cells) = rect(cage, start, w, h, &used, rank)? {
                        if cells.iter().any(|c| c.face == f) {
                            best = (cells, w, h);
                        }
                    }
                }
            }
        }
        for c in &best.0 {
            used[rank[&c.face]] = true;
        }
        out.push(Region {
            seq: out.len(),
            base: 0,
            w: best.1,
            h: best.2,
            origin: best.0.iter().map(|c| (c.face, None)).collect(),
            cells: best.0,
        });
    }
    Ok(out)
}

// ----------------------------------------------------------------- build

/// Boehm insertion of knot `t` into a cubic B-spline.
fn insert(knots: &mut Vec<f64>, cps: &mut Vec<P3>, t: f64) {
    let mut k = 3;
    while k + 1 < knots.len() - 4 && knots[k + 1] <= t {
        k += 1;
    }
    let mut out = Vec::with_capacity(cps.len() + 1);
    for i in 0..=cps.len() {
        if i + 3 <= k {
            out.push(cps[i]);
        } else if i > k {
            out.push(cps[i - 1]);
        } else {
            let a = (t - knots[i]) / (knots[i + 3] - knots[i]);
            // Exact endpoints keep NaN (unknown) points from spreading.
            out.push(if a == 0.0 {
                cps[i - 1]
            } else if a == 1.0 {
                cps[i]
            } else {
                let (p, q) = (cps[i - 1], cps[i]);
                [0, 1, 2].map(|c| (1.0 - a) * p[c] + a * q[c])
            });
        }
    }
    knots.insert(k + 1, t);
    *cps = out;
}

/// A uniform cubic B-spline over `n` unit spans (`n + 3` points) as the same
/// curve with clamped knots on `[0, n]`.
fn clamp(cps: &[P3], n: usize) -> (Vec<f64>, Vec<P3>) {
    let mut knots: Vec<f64> = (0..n + 7).map(|i| i as f64 - 3.0).collect();
    let mut pts = cps.to_vec();
    for _ in 0..2 {
        insert(&mut knots, &mut pts, 0.0);
        insert(&mut knots, &mut pts, n as f64);
    }
    // Drop the two points living on each outside span.
    let pts: Vec<P3> = pts[2..pts.len() - 2].to_vec();
    let mut knots: Vec<f64> = knots[2..knots.len() - 2].to_vec();
    knots[0] = 0.0;
    let last = knots.len() - 1;
    knots[last] = n as f64;
    (knots, pts)
}

fn dist(a: P3, b: P3) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Builds a region at fine `level`. Unless `approx`, only an exact patch is
/// accepted (`Ok(None)` when a corner is extraordinary).
fn build(
    levels: &mut Levels,
    r: &Region,
    level: u32,
    approx: bool,
    options: &ToNurbsOptions,
    limits1: &[VertexLimit],
) -> Result<Option<NurbsPatch>, ToNurbsError> {
    let depth = level - r.base as u32;
    levels.ensure(level + if approx { SAMPLE_LEVELS } else { 0 })?;
    let n = 1usize << depth;
    let (nu, nv) = (r.w * n, r.h * n);
    let mut fine = vec![r.cells[0]; nu * nv];
    for y in 0..r.h {
        for x in 0..r.w {
            let sub = levels.descend(r.base, r.cells[y * r.w + x], depth);
            for (i, c) in sub.into_iter().enumerate() {
                fine[(y * n + i / n) * nu + x * n + i % n] = c;
            }
        }
    }
    let lv = level as usize;
    let cage = &levels.cages[lv];
    let (cu, cv) = (nu + 3, nv + 3);
    let mut net = vec![[f64::NAN; 3]; cu * cv];
    // Irregular fine quads may only sit in the 2 x 2 block at a region corner.
    let block = |x: usize, y: usize| -> Option<usize> {
        let (lo_x, hi_x) = (x < 2, x + 2 >= nu);
        let (lo_y, hi_y) = (y < 2, y + 2 >= nv);
        [(lo_x, lo_y), (hi_x, lo_y), (hi_x, hi_y), (lo_x, hi_y)]
            .iter()
            .position(|&(a, b)| a && b)
    };
    let mut irregular = Vec::new();
    let mut flagged = [false; 4];
    for y in 0..nv {
        for x in 0..nu {
            let cell = fine[y * nu + x];
            let Some(cp) = grid_patch(cage, cell)? else {
                match block(x, y) {
                    Some(_) if !approx => return Ok(None),
                    Some(k) => {
                        flagged[k] = true;
                        irregular.push((x, y, cell));
                    }
                    None => {
                        return Err(ToNurbsError::IrregularRegion {
                            face: cell.face.index,
                        })
                    }
                }
                continue;
            };
            for j in 0..4 {
                for i in 0..4 {
                    let slot = &mut net[(y + j) * cu + x + i];
                    let p = cp[4 * j + i];
                    // Neighbouring quads share these points exactly.
                    *slot = p;
                }
            }
        }
    }
    // Clamp rows (u), then columns (v).
    let mut rows = Vec::with_capacity(cv);
    let mut ku = Vec::new();
    for j in 0..cv {
        let (k, pts) = clamp(&net[j * cu..(j + 1) * cu], nu);
        ku = k;
        rows.push(pts);
    }
    let mu = rows[0].len();
    let mut control = vec![[0.0; 3]; mu * cv];
    let mut kv = Vec::new();
    for i in 0..mu {
        let col: Vec<P3> = rows.iter().map(|r| r[i]).collect();
        let (k, pts) = clamp(&col, nv);
        kv = k;
        for (j, p) in pts.into_iter().enumerate() {
            control[j * mu + i] = p;
        }
    }
    let mv = cv;
    let fine_corner = [(0, 0), (nu - 1, 0), (nu - 1, nv - 1), (0, nv - 1)];
    let mut ev_corners = Vec::new();
    let mut side_fix = Vec::new();
    for k in (0..4).filter(|&k| flagged[k]) {
        let (ci, cj) = [(0, 0), (mu - 1, 0), (mu - 1, mv - 1), (0, mv - 1)][k];
        let (fx, fy) = fine_corner[k];
        let cell = fine[fy * nu + fx];
        let vtx = corner(cage, cell, k)?;
        let lim = &limits1[levels.vrank[lv][&vtx]];
        control[cj * mu + ci] = lim.point;
        let di = if ci == 0 { 1 } else { mu - 2 };
        let dj = if cj == 0 { 1 } else { mv - 2 };
        // Side control points next to the corner that the irregular quads
        // left unknown: fixed by the limit point of the next fine vertex along
        // that side, which both regions sharing the side compute alike.
        let along_u = corner(cage, cell, if k % 2 == 0 { k + 1 } else { k + 3 } % 4)?;
        let along_v = corner(cage, cell, if k % 2 == 0 { k + 3 } else { k + 1 } % 4)?;
        if control[cj * mu + di][0].is_nan() {
            side_fix.push((
                true,
                cj,
                di,
                if ci == 0 { 1.0 } else { nu as f64 - 1.0 },
                along_u,
            ));
        }
        if control[dj * mu + ci][0].is_nan() {
            side_fix.push((
                false,
                ci,
                dj,
                if cj == 0 { 1.0 } else { nv as f64 - 1.0 },
                along_v,
            ));
        }
        ev_corners.push((k, lim.point, cell));
    }
    if !side_fix.is_empty() {
        levels.limits_at(lv)?;
        let lims = &levels.limits[&lv];
        for (is_u, line, at, t, vtx) in side_fix {
            let target = lims[levels.vrank[lv][&vtx]].point;
            let (knots, count) = if is_u { (&ku, mu) } else { (&kv, mv) };
            let idx = |m: usize| if is_u { line * mu + m } else { m * mu + line };
            let (span, b) = basis(knots, count, t);
            let mut rest = target;
            let mut own = 0.0;
            for (a, w) in b.iter().enumerate() {
                let m = span - 3 + a;
                if m == at {
                    own = *w;
                } else {
                    let q = control[idx(m)];
                    rest = [0, 1, 2].map(|c| rest[c] - w * q[c]);
                }
            }
            control[idx(at)] = rest.map(|c| c / own);
        }
    }
    if control.iter().flatten().any(|c| !c.is_finite()) {
        return Err(ToNurbsError::IrregularRegion {
            face: r.cells[0].face.index,
        });
    }
    let (mut mu, mut mv) = (mu, mv);
    if options.ev_process == EvProcess::LocalG1 && !ev_corners.is_empty() {
        let lo_u = flagged[0] || flagged[3];
        let hi_u = flagged[1] || flagged[2];
        let lo_v = flagged[0] || flagged[1];
        let hi_v = flagged[2] || flagged[3];
        let mut ins_u = Vec::new();
        if lo_u {
            ins_u.push(0.5);
        }
        if hi_u {
            ins_u.push(nu as f64 - 0.5);
        }
        let mut ins_v = Vec::new();
        if lo_v {
            ins_v.push(0.5);
        }
        if hi_v {
            ins_v.push(nv as f64 - 0.5);
        }
        let mut rows: Vec<Vec<P3>> = (0..mv)
            .map(|j| control[j * mu..(j + 1) * mu].to_vec())
            .collect();
        let mut nku = ku.clone();
        for row in rows.iter_mut() {
            nku = ku.clone();
            for &t in &ins_u {
                insert(&mut nku, row, t);
            }
        }
        ku = nku;
        mu = rows[0].len();
        let mut cols: Vec<Vec<P3>> = (0..mu)
            .map(|i| rows.iter().map(|r| r[i]).collect())
            .collect();
        let mut nkv = kv.clone();
        for col in cols.iter_mut() {
            nkv = kv.clone();
            for &t in &ins_v {
                insert(&mut nkv, col, t);
            }
        }
        kv = nkv;
        mv = cols[0].len();
        control = vec![[0.0; 3]; mu * mv];
        for (i, col) in cols.iter().enumerate() {
            for (j, p) in col.iter().enumerate() {
                control[j * mu + i] = *p;
            }
        }
        for &(k, point, cell) in &ev_corners {
            let (ci, cj) = [(0, 0), (mu - 1, 0), (mu - 1, mv - 1), (0, mv - 1)][k];
            let mut face1 = cell.face;
            for l in (2..=lv).rev() {
                face1 = parent_face(levels, l, face1);
            }
            let Some(nrm) =
                limits1[levels.vrank[lv][&corner(&levels.cages[lv], cell, k)?]].normal_at(face1)
            else {
                continue;
            };
            let di = if ci == 0 { 1 } else { mu - 2 };
            let dj = if cj == 0 { 1 } else { mv - 2 };
            for at in [cj * mu + di, dj * mu + ci] {
                let p = &mut control[at];
                let d = [0, 1, 2].map(|c| p[c] - point[c]);
                let s = d[0] * nrm[0] + d[1] * nrm[1] + d[2] * nrm[2];
                *p = [0, 1, 2].map(|c| p[c] - s * nrm[c]);
            }
        }
    }
    let scale = 1.0 / n as f64;
    let cells = r
        .cells
        .iter()
        .zip(&r.origin)
        .enumerate()
        .map(|(i, (c, &(face, child)))| PatchCell {
            face,
            child,
            rot: c.rot as u8,
            at: [(i % r.w) as u32, (i / r.w) as u32],
        })
        .collect();
    let mut patch = NurbsPatch {
        cells,
        knots: [
            ku.iter().map(|t| t * scale).collect(),
            kv.iter().map(|t| t * scale).collect(),
        ],
        count: [mu, mv],
        control,
        exact: ev_corners.is_empty(),
        approximation: (!ev_corners.is_empty()).then_some(EV_PATCH_APPROX),
        ev_corners: ev_corners.iter().map(|e| (e.0 as u8, e.1)).collect(),
        max_deviation: 0.0,
    };
    // Measure: the limit points at the approximated corners, and every exact
    // sub-quad of the irregular quads refined SAMPLE_LEVELS more times.
    let m = 1usize << SAMPLE_LEVELS;
    let mut worst: f64 = 0.0;
    for &(k, point, _) in &ev_corners {
        let (u, v) = (corner_uv(k, r.w), corner_uv((k + 3) % 4, r.h));
        worst = worst.max(dist(eval_patch(&patch, u, v), point));
    }
    for &(x, y, cell) in &irregular {
        let sample_cage = &levels.cages[lv + SAMPLE_LEVELS as usize];
        let sub = levels.descend(lv, cell, SAMPLE_LEVELS);
        for (i, sc) in sub.iter().enumerate() {
            let Some(cp) = regular_patch(sample_cage, sc.face)? else {
                continue;
            };
            let (sx, sy) = (i % m, i / m);
            for b in 0..5 {
                for a in 0..5 {
                    let (s, t) = (a as f64 / 4.0, b as f64 / 4.0);
                    let (lu, lw) = to_local(sc.rot, s, t, 1.0);
                    let exact = eval_bicubic(&cp, lu, lw);
                    let u = scale * (x as f64 + (sx as f64 + s) / m as f64);
                    let v = scale * (y as f64 + (sy as f64 + t) / m as f64);
                    worst = worst.max(dist(eval_patch(&patch, u, v), exact));
                }
            }
        }
    }
    patch.max_deviation = worst;
    Ok(Some(patch))
}

/// The parent (at `level - 1`) of `face` at `level`.
fn parent_face(levels: &Levels, level: usize, face: FaceId) -> FaceId {
    let r = levels.rank[level][&face];
    let p = levels.offset[level - 1].partition_point(|&o| o <= r) - 1;
    levels.faces[level - 1][p]
}

/// The `u` of patch corner `k` (pass `(k + 3) % 4` for `v`) on `len` cells.
fn corner_uv(k: usize, len: usize) -> f64 {
    if k == 1 || k == 2 {
        len as f64
    } else {
        0.0
    }
}
