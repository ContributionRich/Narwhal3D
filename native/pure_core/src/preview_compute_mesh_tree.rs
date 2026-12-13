//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Display-only preorder mesh-part tree packet builder for viewport publication.
//! Never authoritative document or manufacturing geometry.
//!
//! Builds `MeshPart`-compatible preorder arrays and flat owned payload buffers
//! matching `native/host_core/src/scene.rs` (`MeshPart` / `nh_scene_mesh_check`).
//! Python retains only the ctypes hand-over and caller-buffer lifetime handle.

use std::mem::size_of;
use std::ptr;

pub const PART_VERSION: u32 = 1;
pub const PART_GROUP: u32 = 1;

pub const MAX_VERTICES: u64 = 0x1000_0000;
pub const MAX_CORNERS: u64 = 0x2000_0000;
pub const MAX_PARTS: usize = 0x10_0000;
pub const MAX_DEPTH: usize = 256;
pub const PROGRAM_MAX: usize = 16;

pub const OP_RECALC_NORMALS: u8 = 1;
pub const OP_SHADE_SMOOTH: u8 = 2;
pub const OP_WELD: u8 = 3;
pub const OP_SPLIT_SHARP: u8 = 4;
pub const OP_SPLIT_LISTED: u8 = 5;
pub const OP_DISSOLVE_FLAT: u8 = 6;
pub const OP_FRAME_UV: u8 = 7;

pub const STATUS_OK: i32 = 0;
pub const STATUS_POINTER_ERROR: i32 = -1;
pub const STATUS_INVALID_INPUT: i32 = -2;
pub const STATUS_CAPACITY: i32 = -3;

/// Binary-compatible with `native/host_core/src/scene.rs::MeshPart`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MeshPart {
    pub version: u32,
    pub size: u32,
    pub positions: *const f64,
    pub face_offsets: *const u32,
    pub face_indices: *const u32,
    pub loose_edges: *const u32,
    pub split_edges: *const u32,
    pub uv_frame: *const f64,
    pub matrix: *const f32,
    pub program: *const u8,
    pub vertex_count: u64,
    pub face_count: u64,
    pub loose_edge_count: u64,
    pub split_edge_count: u64,
    pub program_length: u32,
    pub flags: u32,
    pub descendants: u32,
    pub reserved: u32,
    pub weld_distance: f64,
    pub sharp_angle: f64,
    pub dissolve_angle: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MeshTreeNodeInput {
    pub flags: u32,
    pub child_offset: u32,
    pub child_count: u32,
    pub reserved: u32,
    pub positions: *const f64,
    pub positions_len: u64,
    pub face_offsets: *const u32,
    pub face_offsets_len: u64,
    pub face_indices: *const u32,
    pub face_indices_len: u64,
    pub loose_edges: *const u32,
    pub loose_edges_len: u64,
    pub split_edges: *const u32,
    pub split_edges_len: u64,
    pub program: *const u8,
    pub program_len: u32,
    pub has_uv_frame: u32,
    pub uv_frame: *const f64,
    pub weld_distance: f64,
    pub sharp_angle: f64,
    pub dissolve_angle: f64,
}

impl Default for MeshTreeNodeInput {
    fn default() -> Self {
        Self {
            flags: 0,
            child_offset: 0,
            child_count: 0,
            reserved: 0,
            positions: ptr::null(),
            positions_len: 0,
            face_offsets: ptr::null(),
            face_offsets_len: 0,
            face_indices: ptr::null(),
            face_indices_len: 0,
            loose_edges: ptr::null(),
            loose_edges_len: 0,
            split_edges: ptr::null(),
            split_edges_len: 0,
            program: ptr::null(),
            program_len: 0,
            has_uv_frame: 0,
            uv_frame: ptr::null(),
            weld_distance: 0.0,
            sharp_angle: 0.0,
            dissolve_angle: 0.0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MeshTreeEdgeInput {
    pub child_node: u32,
    pub has_matrix: u32,
    pub matrix: [f32; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MeshTreeOutputBuffers {
    pub parts: *mut MeshPart,
    pub parts_cap: usize,
    pub positions: *mut f64,
    pub positions_cap: usize,
    pub face_offsets: *mut u32,
    pub face_offsets_cap: usize,
    pub face_indices: *mut u32,
    pub face_indices_cap: usize,
    pub loose_edges: *mut u32,
    pub loose_edges_cap: usize,
    pub split_edges: *mut u32,
    pub split_edges_cap: usize,
    pub uv_frames: *mut f64,
    pub uv_frames_cap: usize,
    pub matrices: *mut f32,
    pub matrices_cap: usize,
    pub programs: *mut u8,
    pub programs_cap: usize,
}

impl Default for MeshTreeOutputBuffers {
    fn default() -> Self {
        Self {
            parts: ptr::null_mut(),
            parts_cap: 0,
            positions: ptr::null_mut(),
            positions_cap: 0,
            face_offsets: ptr::null_mut(),
            face_offsets_cap: 0,
            face_indices: ptr::null_mut(),
            face_indices_cap: 0,
            loose_edges: ptr::null_mut(),
            loose_edges_cap: 0,
            split_edges: ptr::null_mut(),
            split_edges_cap: 0,
            uv_frames: ptr::null_mut(),
            uv_frames_cap: 0,
            matrices: ptr::null_mut(),
            matrices_cap: 0,
            programs: ptr::null_mut(),
            programs_cap: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshTreePacketMeta {
    pub part_count: usize,
    pub positions_len: usize,
    pub face_offsets_len: usize,
    pub face_indices_len: usize,
    pub loose_edges_len: usize,
    pub split_edges_len: usize,
    pub uv_frames_len: usize,
    pub matrices_len: usize,
    pub programs_len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshTreeError {
    EmptyTree,
    InvalidRoot,
    InvalidFlags,
    NonZeroReserved,
    CycleDetected,
    DepthExceeded,
    PartCountExceeded,
    ChildOutOfBounds,
    GroupHasGeometry,
    LeafHasChildren,
    MalformedBuffer,
    NonFiniteValue,
    InvalidProgram,
    InvalidUvFrame,
    InvalidMatrix,
    CapacityOverflow,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChildEdge {
    pub child: usize,
    pub matrix: Option<[f32; 16]>,
}

#[derive(Clone, Copy, Debug)]
pub struct LeafData<'a> {
    pub positions: &'a [f64],
    pub face_offsets: &'a [u32],
    pub face_indices: &'a [u32],
    pub loose_edges: &'a [u32],
    pub split_edges: &'a [u32],
    pub program: &'a [u8],
    pub uv_frame: Option<[f64; 9]>,
    pub weld_distance: f64,
    pub sharp_angle: f64,
    pub dissolve_angle: f64,
}

impl<'a> Default for LeafData<'a> {
    fn default() -> Self {
        Self {
            positions: &[],
            face_offsets: &[],
            face_indices: &[],
            loose_edges: &[],
            split_edges: &[],
            program: &[],
            uv_frame: None,
            weld_distance: 0.0,
            sharp_angle: 0.0,
            dissolve_angle: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum NodeSpec<'a> {
    Group { children: &'a [ChildEdge] },
    Leaf(LeafData<'a>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PartRecord {
    pub flags: u32,
    pub descendants: u32,
    pub vertex_count: u64,
    pub face_count: u64,
    pub loose_edge_count: u64,
    pub split_edge_count: u64,
    pub program_length: u32,
    pub weld_distance: f64,
    pub sharp_angle: f64,
    pub dissolve_angle: f64,
    pub positions_offset: usize,
    pub face_offsets_offset: usize,
    pub face_indices_offset: usize,
    pub face_indices_len: usize,
    pub loose_edges_offset: usize,
    pub split_edges_offset: usize,
    pub uv_frame_offset: Option<usize>,
    pub matrix_offset: Option<usize>,
    pub program_offset: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshTreePacket {
    pub parts: Vec<PartRecord>,
    pub positions: Vec<f64>,
    pub face_offsets: Vec<u32>,
    pub face_indices: Vec<u32>,
    pub loose_edges: Vec<u32>,
    pub split_edges: Vec<u32>,
    pub uv_frames: Vec<f64>,
    pub matrices: Vec<f32>,
    pub programs: Vec<u8>,
}

impl MeshTreePacket {
    pub fn meta(&self) -> MeshTreePacketMeta {
        MeshTreePacketMeta {
            part_count: self.parts.len(),
            positions_len: self.positions.len(),
            face_offsets_len: self.face_offsets.len(),
            face_indices_len: self.face_indices.len(),
            loose_edges_len: self.loose_edges.len(),
            split_edges_len: self.split_edges.len(),
            uv_frames_len: self.uv_frames.len(),
            matrices_len: self.matrices.len(),
            programs_len: self.programs.len(),
        }
    }
}

fn storable_positions(values: &[f64]) -> bool {
    values
        .iter()
        .all(|&v| v.is_finite() && v.abs() <= f32::MAX as f64)
}

fn pairs_ok(pairs: &[u32], vertices: u64) -> bool {
    pairs
        .chunks_exact(2)
        .all(|p| u64::from(p[0]) < vertices && u64::from(p[1]) < vertices && p[0] != p[1])
}

fn program_ok(leaf: &LeafData<'_>) -> bool {
    if leaf.program.len() > PROGRAM_MAX {
        return false;
    }
    let mut removed = false;
    let mut framed = false;
    for &op in leaf.program {
        match op {
            OP_RECALC_NORMALS | OP_SHADE_SMOOTH => {}
            OP_WELD => {
                if !(leaf.weld_distance.is_finite() && leaf.weld_distance >= 0.0) {
                    return false;
                }
                removed = true;
            }
            OP_SPLIT_SHARP => {
                if !leaf.sharp_angle.is_finite() {
                    return false;
                }
            }
            OP_SPLIT_LISTED => {
                if removed {
                    return false;
                }
            }
            OP_DISSOLVE_FLAT => {
                if !(leaf.dissolve_angle.is_finite() && leaf.dissolve_angle >= 0.0) {
                    return false;
                }
                removed = true;
            }
            OP_FRAME_UV => framed = true,
            _ => return false,
        }
    }
    framed == leaf.uv_frame.is_some()
}

fn validate_leaf(leaf: &LeafData<'_>) -> Result<(u64, u64, u64, u64, u64), MeshTreeError> {
    if !leaf.weld_distance.is_finite()
        || !leaf.sharp_angle.is_finite()
        || !leaf.dissolve_angle.is_finite()
    {
        return Err(MeshTreeError::NonFiniteValue);
    }
    if !leaf.positions.len().is_multiple_of(3) {
        return Err(MeshTreeError::MalformedBuffer);
    }
    let vertex_count = (leaf.positions.len() / 3) as u64;
    if vertex_count > MAX_VERTICES {
        return Err(MeshTreeError::CapacityOverflow);
    }
    if !storable_positions(leaf.positions) {
        return Err(MeshTreeError::NonFiniteValue);
    }

    let (face_count, corners) = match leaf.face_offsets.len() {
        0 => {
            if !leaf.face_indices.is_empty() {
                return Err(MeshTreeError::MalformedBuffer);
            }
            (0u64, 0u64)
        }
        1 => {
            if leaf.face_offsets.first().copied() != Some(0) || !leaf.face_indices.is_empty() {
                return Err(MeshTreeError::MalformedBuffer);
            }
            (0u64, 0u64)
        }
        n => {
            let fc = (n - 1) as u64;
            if fc > MAX_CORNERS {
                return Err(MeshTreeError::CapacityOverflow);
            }
            if leaf.face_offsets.first().copied() != Some(0)
                || leaf.face_offsets.windows(2).any(|w| w[1] < w[0])
            {
                return Err(MeshTreeError::MalformedBuffer);
            }
            let Some(&last_offset) = leaf.face_offsets.last() else {
                return Err(MeshTreeError::MalformedBuffer);
            };
            let c = u64::from(last_offset);
            if c > MAX_CORNERS {
                return Err(MeshTreeError::CapacityOverflow);
            }
            if leaf.face_indices.len() as u64 != c {
                return Err(MeshTreeError::MalformedBuffer);
            }
            if leaf
                .face_indices
                .iter()
                .any(|&idx| u64::from(idx) >= vertex_count)
            {
                return Err(MeshTreeError::MalformedBuffer);
            }
            (fc, c)
        }
    };

    if !leaf.loose_edges.len().is_multiple_of(2) || !leaf.split_edges.len().is_multiple_of(2) {
        return Err(MeshTreeError::MalformedBuffer);
    }
    let loose_edge_count = (leaf.loose_edges.len() / 2) as u64;
    let split_edge_count = (leaf.split_edges.len() / 2) as u64;
    if loose_edge_count > MAX_CORNERS || split_edge_count > MAX_CORNERS {
        return Err(MeshTreeError::CapacityOverflow);
    }
    if !pairs_ok(leaf.loose_edges, vertex_count) || !pairs_ok(leaf.split_edges, vertex_count) {
        return Err(MeshTreeError::MalformedBuffer);
    }

    if let Some(frame) = leaf.uv_frame {
        if !frame.iter().all(|v| v.is_finite()) {
            return Err(MeshTreeError::InvalidUvFrame);
        }
    }
    if !program_ok(leaf) {
        return Err(MeshTreeError::InvalidProgram);
    }

    Ok((
        vertex_count,
        face_count,
        corners,
        loose_edge_count,
        split_edge_count,
    ))
}

/// Build a preorder `MeshTreePacket` from a graph of `NodeSpec`s rooted at `root`.
///
/// Validates cycles, depth bounds, part/vertex/corner limits, matrices, polygon
/// buffers, edge pairs, UV frames, and program steps before returning.
pub fn build_packet(nodes: &[NodeSpec<'_>], root: usize) -> Result<MeshTreePacket, MeshTreeError> {
    if nodes.is_empty() {
        return Err(MeshTreeError::EmptyTree);
    }
    if root >= nodes.len() {
        return Err(MeshTreeError::InvalidRoot);
    }

    let mut packet = MeshTreePacket::default();
    let mut total_vertices = 0u64;
    let mut total_corners = 0u64;

    let emit_node = |node_idx: usize,
                     matrix: Option<[f32; 16]>,
                     packet: &mut MeshTreePacket,
                     total_vertices: &mut u64,
                     total_corners: &mut u64|
     -> Result<(usize, bool), MeshTreeError> {
        if packet.parts.len() >= MAX_PARTS {
            return Err(MeshTreeError::PartCountExceeded);
        }
        let Some(node) = nodes.get(node_idx) else {
            return Err(MeshTreeError::ChildOutOfBounds);
        };
        let matrix_offset = match matrix {
            Some(m) => {
                if !m.iter().all(|v| v.is_finite()) {
                    return Err(MeshTreeError::InvalidMatrix);
                }
                let off = packet.matrices.len();
                packet.matrices.extend_from_slice(&m);
                Some(off)
            }
            None => None,
        };
        let part_idx = packet.parts.len();
        match node {
            NodeSpec::Group { .. } => {
                packet.parts.push(PartRecord {
                    flags: PART_GROUP,
                    descendants: 0,
                    vertex_count: 0,
                    face_count: 0,
                    loose_edge_count: 0,
                    split_edge_count: 0,
                    program_length: 0,
                    weld_distance: 0.0,
                    sharp_angle: 0.0,
                    dissolve_angle: 0.0,
                    positions_offset: 0,
                    face_offsets_offset: 0,
                    face_indices_offset: 0,
                    face_indices_len: 0,
                    loose_edges_offset: 0,
                    split_edges_offset: 0,
                    uv_frame_offset: None,
                    matrix_offset,
                    program_offset: 0,
                });
                Ok((part_idx, true))
            }
            NodeSpec::Leaf(leaf) => {
                let (vertex_count, face_count, corners, loose_edge_count, split_edge_count) =
                    validate_leaf(leaf)?;
                *total_vertices = total_vertices
                    .checked_add(vertex_count)
                    .ok_or(MeshTreeError::CapacityOverflow)?;
                *total_corners = total_corners
                    .checked_add(corners)
                    .ok_or(MeshTreeError::CapacityOverflow)?;
                if *total_vertices > MAX_VERTICES || *total_corners > MAX_CORNERS {
                    return Err(MeshTreeError::CapacityOverflow);
                }

                let positions_offset = packet.positions.len();
                if vertex_count > 0 {
                    packet.positions.extend_from_slice(leaf.positions);
                }
                let face_offsets_offset = packet.face_offsets.len();
                if face_count > 0 {
                    packet.face_offsets.extend_from_slice(leaf.face_offsets);
                }
                let face_indices_offset = packet.face_indices.len();
                let face_indices_len = leaf.face_indices.len();
                if face_indices_len > 0 {
                    packet.face_indices.extend_from_slice(leaf.face_indices);
                }
                let loose_edges_offset = packet.loose_edges.len();
                if loose_edge_count > 0 {
                    packet.loose_edges.extend_from_slice(leaf.loose_edges);
                }
                let split_edges_offset = packet.split_edges.len();
                if split_edge_count > 0 {
                    packet.split_edges.extend_from_slice(leaf.split_edges);
                }
                let uv_frame_offset = match leaf.uv_frame {
                    Some(frame) => {
                        let off = packet.uv_frames.len();
                        packet.uv_frames.extend_from_slice(&frame);
                        Some(off)
                    }
                    None => None,
                };
                let program_offset = packet.programs.len();
                if !leaf.program.is_empty() {
                    packet.programs.extend_from_slice(leaf.program);
                }
                let program_length = u32::try_from(leaf.program.len())
                    .map_err(|_| MeshTreeError::CapacityOverflow)?;

                packet.parts.push(PartRecord {
                    flags: 0,
                    descendants: 0,
                    vertex_count,
                    face_count,
                    loose_edge_count,
                    split_edge_count,
                    program_length,
                    weld_distance: leaf.weld_distance,
                    sharp_angle: leaf.sharp_angle,
                    dissolve_angle: leaf.dissolve_angle,
                    positions_offset,
                    face_offsets_offset,
                    face_indices_offset,
                    face_indices_len,
                    loose_edges_offset,
                    split_edges_offset,
                    uv_frame_offset,
                    matrix_offset,
                    program_offset,
                });
                Ok((part_idx, false))
            }
        }
    };

    struct Frame {
        node_idx: usize,
        part_idx: usize,
        next_child: usize,
    }

    let mut on_stack = vec![false; nodes.len()];
    let mut stack: Vec<Frame> = Vec::new();

    let (root_part_idx, root_is_group) = emit_node(
        root,
        None,
        &mut packet,
        &mut total_vertices,
        &mut total_corners,
    )?;
    if root_is_group {
        if let Some(flag) = on_stack.get_mut(root) {
            *flag = true;
        }
        stack.push(Frame {
            node_idx: root,
            part_idx: root_part_idx,
            next_child: 0,
        });
    }

    while let Some(top) = stack.last_mut() {
        let children = match nodes.get(top.node_idx) {
            Some(NodeSpec::Group { children }) => *children,
            _ => return Err(MeshTreeError::ChildOutOfBounds),
        };
        if let Some(edge) = children.get(top.next_child) {
            top.next_child += 1;
            if edge.child >= nodes.len() {
                return Err(MeshTreeError::ChildOutOfBounds);
            }
            if on_stack.get(edge.child).copied() == Some(true) {
                return Err(MeshTreeError::CycleDetected);
            }
            if stack.len() >= MAX_DEPTH {
                return Err(MeshTreeError::DepthExceeded);
            }
            let (child_part_idx, child_is_group) = emit_node(
                edge.child,
                edge.matrix,
                &mut packet,
                &mut total_vertices,
                &mut total_corners,
            )?;
            if child_is_group {
                if let Some(flag) = on_stack.get_mut(edge.child) {
                    *flag = true;
                }
                stack.push(Frame {
                    node_idx: edge.child,
                    part_idx: child_part_idx,
                    next_child: 0,
                });
            }
        } else if let Some(finished) = stack.pop() {
            if let Some(flag) = on_stack.get_mut(finished.node_idx) {
                *flag = false;
            }
            let total_descendants = packet
                .parts
                .len()
                .checked_sub(finished.part_idx + 1)
                .ok_or(MeshTreeError::CapacityOverflow)?;
            let desc_u32 =
                u32::try_from(total_descendants).map_err(|_| MeshTreeError::CapacityOverflow)?;
            if let Some(part) = packet.parts.get_mut(finished.part_idx) {
                part.descendants = desc_u32;
            }
        }
    }

    Ok(packet)
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    if len == 0 {
        return Some((0, 0));
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

/// Copy `src` into caller-owned output storage without forming `&mut [T]` over
/// potentially uninitialized (`MaybeUninit`) memory.
///
/// # Safety
/// When `!src.is_empty()`, `dst` must be non-null, aligned for `T`, writable
/// for `src.len()` elements, and non-overlapping with `src`.
unsafe fn write_output_slice<T: Copy>(dst: *mut T, src: &[T]) {
    if !src.is_empty() {
        unsafe { ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len()) };
    }
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    if a.0 == a.1 || b.0 == b.1 {
        return false;
    }
    a.0 < b.1 && b.0 < a.1
}

fn any_overlap(target: (usize, usize), against: &[(usize, usize)]) -> bool {
    against.iter().any(|&other| ranges_overlap(target, other))
}

/// Caller-buffer C ABI for building a preorder `MeshPart` tree packet.
///
/// Transactional guarantees:
/// - On `-1` (pointer/alignment/overflow/aliasing error) or `-2` (cycle, depth,
///   count, non-finite, or malformed buffer input): zero writes to `meta` or any
///   output buffer.
/// - On `-3` (capacity query / undersized output buffer): writes required sizes
///   to `meta` and performs zero writes to any output buffer.
/// - On `0` (success): writes flat output buffers, populates `outputs.parts`
///   with `MeshPart` structs pointing into the caller's flat output buffers, and
///   writes `meta`.
///
/// # Safety
/// Every non-empty input span must be readable and initialized for its stated
/// length. `outputs` must be readable for one `MeshTreeOutputBuffers`, `meta`
/// must be writable for one `MeshTreePacketMeta`, and every non-empty output
/// buffer must be writable for its stated capacity (uninitialized output
/// storage such as `MaybeUninit` is supported). All output buffers and
/// `meta` must be mutually disjoint and disjoint from all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_mesh_tree_packet_v1(
    nodes: *const MeshTreeNodeInput,
    node_count: usize,
    edges: *const MeshTreeEdgeInput,
    edge_count: usize,
    root_index: usize,
    outputs: *const MeshTreeOutputBuffers,
    meta: *mut MeshTreePacketMeta,
) -> i32 {
    let Some(meta_range) = byte_range(meta, 1) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(outputs_range) = byte_range(outputs, 1) else {
        return STATUS_POINTER_ERROR;
    };
    if ranges_overlap(meta_range, outputs_range) {
        return STATUS_POINTER_ERROR;
    }
    if node_count > MAX_PARTS || edge_count > MAX_PARTS {
        return STATUS_INVALID_INPUT;
    }
    let Some(nodes_range) = byte_range(nodes, node_count) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(edges_range) = byte_range(edges, edge_count) else {
        return STATUS_POINTER_ERROR;
    };
    if ranges_overlap(meta_range, nodes_range) || ranges_overlap(meta_range, edges_range) {
        return STATUS_POINTER_ERROR;
    }

    let out = unsafe { &*outputs };
    let Some(r_parts) = byte_range(out.parts.cast_const(), out.parts_cap) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(r_pos) = byte_range(out.positions.cast_const(), out.positions_cap) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(r_foff) = byte_range(out.face_offsets.cast_const(), out.face_offsets_cap) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(r_fidx) = byte_range(out.face_indices.cast_const(), out.face_indices_cap) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(r_loose) = byte_range(out.loose_edges.cast_const(), out.loose_edges_cap) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(r_split) = byte_range(out.split_edges.cast_const(), out.split_edges_cap) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(r_uv) = byte_range(out.uv_frames.cast_const(), out.uv_frames_cap) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(r_mat) = byte_range(out.matrices.cast_const(), out.matrices_cap) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(r_prog) = byte_range(out.programs.cast_const(), out.programs_cap) else {
        return STATUS_POINTER_ERROR;
    };

    let write_ranges = [
        meta_range, r_parts, r_pos, r_foff, r_fidx, r_loose, r_split, r_uv, r_mat, r_prog,
    ];
    for i in 0..write_ranges.len() {
        let Some(&ri) = write_ranges.get(i) else {
            return STATUS_POINTER_ERROR;
        };
        if i > 0
            && (ranges_overlap(ri, outputs_range)
                || ranges_overlap(ri, nodes_range)
                || ranges_overlap(ri, edges_range))
        {
            return STATUS_POINTER_ERROR;
        }
        for j in (i + 1)..write_ranges.len() {
            let Some(&rj) = write_ranges.get(j) else {
                return STATUS_POINTER_ERROR;
            };
            if ranges_overlap(ri, rj) {
                return STATUS_POINTER_ERROR;
            }
        }
    }

    if node_count == 0 || root_index >= node_count {
        return STATUS_INVALID_INPUT;
    }

    let Some(node_slice) = (unsafe { crate::checked_slice(nodes, node_count) }) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(edge_slice) = (unsafe { crate::checked_slice(edges, edge_count) }) else {
        return STATUS_POINTER_ERROR;
    };

    let mut parsed_edges = Vec::with_capacity(edge_slice.len());
    for e in edge_slice {
        if e.has_matrix > 1 {
            return STATUS_INVALID_INPUT;
        }
        let matrix = if e.has_matrix == 1 {
            if !e.matrix.iter().all(|v| v.is_finite()) {
                return STATUS_INVALID_INPUT;
            }
            Some(e.matrix)
        } else {
            None
        };
        parsed_edges.push(ChildEdge {
            child: e.child_node as usize,
            matrix,
        });
    }

    let mut specs: Vec<NodeSpec<'_>> = Vec::with_capacity(node_slice.len());
    for n in node_slice {
        if n.reserved != 0 || (n.flags & !PART_GROUP) != 0 {
            return STATUS_INVALID_INPUT;
        }
        if (n.flags & PART_GROUP) != 0 {
            if n.positions_len != 0
                || n.face_offsets_len != 0
                || n.face_indices_len != 0
                || n.loose_edges_len != 0
                || n.split_edges_len != 0
                || n.program_len != 0
                || n.has_uv_frame != 0
                || !n.uv_frame.is_null()
                || !n.weld_distance.is_finite()
                || !n.sharp_angle.is_finite()
                || !n.dissolve_angle.is_finite()
            {
                return STATUS_INVALID_INPUT;
            }
            let start = n.child_offset as usize;
            let count = n.child_count as usize;
            let Some(end) = start.checked_add(count) else {
                return STATUS_INVALID_INPUT;
            };
            let Some(children) = parsed_edges.get(start..end) else {
                return STATUS_INVALID_INPUT;
            };
            specs.push(NodeSpec::Group { children });
        } else {
            if n.child_count != 0 || n.has_uv_frame > 1 {
                return STATUS_INVALID_INPUT;
            }
            if n.has_uv_frame == 0 && !n.uv_frame.is_null() {
                return STATUS_INVALID_INPUT;
            }
            let Ok(pos_len) = usize::try_from(n.positions_len) else {
                return STATUS_INVALID_INPUT;
            };
            let Ok(foff_len) = usize::try_from(n.face_offsets_len) else {
                return STATUS_INVALID_INPUT;
            };
            let Ok(fidx_len) = usize::try_from(n.face_indices_len) else {
                return STATUS_INVALID_INPUT;
            };
            let Ok(loose_len) = usize::try_from(n.loose_edges_len) else {
                return STATUS_INVALID_INPUT;
            };
            let Ok(split_len) = usize::try_from(n.split_edges_len) else {
                return STATUS_INVALID_INPUT;
            };
            let prog_len = n.program_len as usize;

            // Bound lengths before forming slices.
            if pos_len as u64 > MAX_VERTICES.saturating_mul(3)
                || foff_len as u64 > MAX_CORNERS.saturating_add(1)
                || fidx_len as u64 > MAX_CORNERS
                || loose_len as u64 > MAX_CORNERS.saturating_mul(2)
                || split_len as u64 > MAX_CORNERS.saturating_mul(2)
                || prog_len > PROGRAM_MAX
            {
                return STATUS_INVALID_INPUT;
            }

            let Some(rp) = byte_range(n.positions, pos_len) else {
                return STATUS_POINTER_ERROR;
            };
            let Some(rfo) = byte_range(n.face_offsets, foff_len) else {
                return STATUS_POINTER_ERROR;
            };
            let Some(rfi) = byte_range(n.face_indices, fidx_len) else {
                return STATUS_POINTER_ERROR;
            };
            let Some(rl) = byte_range(n.loose_edges, loose_len) else {
                return STATUS_POINTER_ERROR;
            };
            let Some(rs) = byte_range(n.split_edges, split_len) else {
                return STATUS_POINTER_ERROR;
            };
            let Some(rpr) = byte_range(n.program, prog_len) else {
                return STATUS_POINTER_ERROR;
            };
            let ruv = if n.has_uv_frame == 1 {
                let Some(r) = byte_range(n.uv_frame, 9) else {
                    return STATUS_POINTER_ERROR;
                };
                r
            } else {
                (0, 0)
            };

            if any_overlap(rp, &write_ranges)
                || any_overlap(rfo, &write_ranges)
                || any_overlap(rfi, &write_ranges)
                || any_overlap(rl, &write_ranges)
                || any_overlap(rs, &write_ranges)
                || any_overlap(rpr, &write_ranges)
                || any_overlap(ruv, &write_ranges)
            {
                return STATUS_POINTER_ERROR;
            }

            let Some(positions) = (unsafe { crate::checked_slice(n.positions, pos_len) }) else {
                return STATUS_POINTER_ERROR;
            };
            let Some(face_offsets) = (unsafe { crate::checked_slice(n.face_offsets, foff_len) })
            else {
                return STATUS_POINTER_ERROR;
            };
            let Some(face_indices) = (unsafe { crate::checked_slice(n.face_indices, fidx_len) })
            else {
                return STATUS_POINTER_ERROR;
            };
            let Some(loose_edges) = (unsafe { crate::checked_slice(n.loose_edges, loose_len) })
            else {
                return STATUS_POINTER_ERROR;
            };
            let Some(split_edges) = (unsafe { crate::checked_slice(n.split_edges, split_len) })
            else {
                return STATUS_POINTER_ERROR;
            };
            let Some(program) = (unsafe { crate::checked_slice(n.program, prog_len) }) else {
                return STATUS_POINTER_ERROR;
            };
            let uv_frame = if n.has_uv_frame == 1 {
                let Some(uv_slice) = (unsafe { crate::checked_slice(n.uv_frame, 9) }) else {
                    return STATUS_POINTER_ERROR;
                };
                let Ok(arr) = <[f64; 9]>::try_from(uv_slice) else {
                    return STATUS_POINTER_ERROR;
                };
                Some(arr)
            } else {
                None
            };

            specs.push(NodeSpec::Leaf(LeafData {
                positions,
                face_offsets,
                face_indices,
                loose_edges,
                split_edges,
                program,
                uv_frame,
                weld_distance: n.weld_distance,
                sharp_angle: n.sharp_angle,
                dissolve_angle: n.dissolve_angle,
            }));
        }
    }

    let Ok(packet) = build_packet(&specs, root_index) else {
        return STATUS_INVALID_INPUT;
    };
    let required = packet.meta();

    if out.parts_cap < required.part_count
        || out.positions_cap < required.positions_len
        || out.face_offsets_cap < required.face_offsets_len
        || out.face_indices_cap < required.face_indices_len
        || out.loose_edges_cap < required.loose_edges_len
        || out.split_edges_cap < required.split_edges_len
        || out.uv_frames_cap < required.uv_frames_len
        || out.matrices_cap < required.matrices_len
        || out.programs_cap < required.programs_len
    {
        unsafe { meta.write(required) };
        return STATUS_CAPACITY;
    }

    if !crate::raw_span_is_valid(out.parts.cast_const(), required.part_count)
        || !crate::raw_span_is_valid(out.positions.cast_const(), required.positions_len)
        || !crate::raw_span_is_valid(out.face_offsets.cast_const(), required.face_offsets_len)
        || !crate::raw_span_is_valid(out.face_indices.cast_const(), required.face_indices_len)
        || !crate::raw_span_is_valid(out.loose_edges.cast_const(), required.loose_edges_len)
        || !crate::raw_span_is_valid(out.split_edges.cast_const(), required.split_edges_len)
        || !crate::raw_span_is_valid(out.uv_frames.cast_const(), required.uv_frames_len)
        || !crate::raw_span_is_valid(out.matrices.cast_const(), required.matrices_len)
        || !crate::raw_span_is_valid(out.programs.cast_const(), required.programs_len)
    {
        return STATUS_POINTER_ERROR;
    }

    // SAFETY: All output spans have been validated via `raw_span_is_valid` and
    // `byte_range` for non-null, alignment, non-wrapping length, sufficient
    // capacity, and pairwise disjointness from every input buffer and other
    // output buffer. Writing via `copy_nonoverlapping` and `ptr::write`
    // avoids forming `&mut [T]` over potentially uninitialized (`MaybeUninit`)
    // caller memory.
    unsafe {
        write_output_slice(out.positions, &packet.positions);
        write_output_slice(out.face_offsets, &packet.face_offsets);
        write_output_slice(out.face_indices, &packet.face_indices);
        write_output_slice(out.loose_edges, &packet.loose_edges);
        write_output_slice(out.split_edges, &packet.split_edges);
        write_output_slice(out.uv_frames, &packet.uv_frames);
        write_output_slice(out.matrices, &packet.matrices);
        write_output_slice(out.programs, &packet.programs);
    }

    let part_size = size_of::<MeshPart>() as u32;
    let pos_base = out.positions.cast_const();
    let foff_base = out.face_offsets.cast_const();
    let fidx_base = out.face_indices.cast_const();
    let loose_base = out.loose_edges.cast_const();
    let split_base = out.split_edges.cast_const();
    let uv_base = out.uv_frames.cast_const();
    let mat_base = out.matrices.cast_const();
    let prog_base = out.programs.cast_const();

    for (idx, rec) in packet.parts.iter().enumerate() {
        let part = MeshPart {
            version: PART_VERSION,
            size: part_size,
            positions: if rec.vertex_count > 0 {
                unsafe { pos_base.add(rec.positions_offset) }
            } else {
                ptr::null()
            },
            face_offsets: if rec.face_count > 0 {
                unsafe { foff_base.add(rec.face_offsets_offset) }
            } else {
                ptr::null()
            },
            face_indices: if rec.face_indices_len > 0 {
                unsafe { fidx_base.add(rec.face_indices_offset) }
            } else {
                ptr::null()
            },
            loose_edges: if rec.loose_edge_count > 0 {
                unsafe { loose_base.add(rec.loose_edges_offset) }
            } else {
                ptr::null()
            },
            split_edges: if rec.split_edge_count > 0 {
                unsafe { split_base.add(rec.split_edges_offset) }
            } else {
                ptr::null()
            },
            uv_frame: match rec.uv_frame_offset {
                Some(off) => unsafe { uv_base.add(off) },
                None => ptr::null(),
            },
            matrix: match rec.matrix_offset {
                Some(off) => unsafe { mat_base.add(off) },
                None => ptr::null(),
            },
            program: if rec.program_length > 0 {
                unsafe { prog_base.add(rec.program_offset) }
            } else {
                ptr::null()
            },
            vertex_count: rec.vertex_count,
            face_count: rec.face_count,
            loose_edge_count: rec.loose_edge_count,
            split_edge_count: rec.split_edge_count,
            program_length: rec.program_length,
            flags: rec.flags,
            descendants: rec.descendants,
            reserved: 0,
            weld_distance: rec.weld_distance,
            sharp_angle: rec.sharp_angle,
            dissolve_angle: rec.dissolve_angle,
        };
        unsafe { out.parts.add(idx).write(part) };
    }

    unsafe { meta.write(required) };
    STATUS_OK
}
