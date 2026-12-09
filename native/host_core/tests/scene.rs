use narwhal_host_core::{scene::*, *};
use std::ffi::{c_char, CString};

/// Owned buffers behind one mesh part.
#[derive(Clone)]
struct Part {
    positions: Vec<f64>,
    offsets: Vec<u32>,
    indices: Vec<u32>,
    loose: Vec<u32>,
    split: Vec<u32>,
    frame: Option<[f64; 9]>,
    matrix: Option<[f32; 16]>,
    program: Vec<u8>,
    group: bool,
    descendants: u32,
}

impl Part {
    /// A unit right-angled tetrahedron with its six real edges, split and smoothed.
    fn tetra() -> Self {
        Self {
            positions: vec![0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1.],
            offsets: vec![0, 3, 6, 9, 12],
            indices: vec![0, 2, 1, 0, 1, 3, 1, 2, 3, 0, 3, 2],
            loose: vec![],
            split: vec![0, 1, 0, 2, 0, 3, 1, 2, 1, 3, 2, 3],
            frame: None,
            matrix: None,
            program: vec![
                OP_RECALC_NORMALS,
                OP_SPLIT_LISTED,
                OP_RECALC_NORMALS,
                OP_SHADE_SMOOTH,
            ],
            group: false,
            descendants: 0,
        }
    }
    /// A three-point polyline: vertices and loose edges only, as a curve is drawn.
    fn polyline() -> Self {
        Self {
            positions: vec![0., 0., 0., 1., 0., 0., 1., 1., 0.],
            offsets: vec![],
            indices: vec![],
            loose: vec![0, 1, 1, 2],
            split: vec![],
            program: vec![],
            ..Self::tetra()
        }
    }
    fn group(descendants: u32) -> Self {
        Self {
            positions: vec![],
            offsets: vec![],
            indices: vec![],
            split: vec![],
            program: vec![],
            group: true,
            descendants,
            ..Self::tetra()
        }
    }
    fn raw(&self) -> MeshPart {
        let ptr = |v: &Vec<u32>| {
            if v.is_empty() {
                std::ptr::null()
            } else {
                v.as_ptr()
            }
        };
        MeshPart {
            version: VERSION,
            size: std::mem::size_of::<MeshPart>() as u32,
            positions: if self.positions.is_empty() {
                std::ptr::null()
            } else {
                self.positions.as_ptr()
            },
            face_offsets: ptr(&self.offsets),
            face_indices: ptr(&self.indices),
            loose_edges: ptr(&self.loose),
            split_edges: ptr(&self.split),
            uv_frame: self.frame.as_ref().map_or(std::ptr::null(), |f| f.as_ptr()),
            matrix: self
                .matrix
                .as_ref()
                .map_or(std::ptr::null(), |m| m.as_ptr()),
            program: if self.program.is_empty() {
                std::ptr::null()
            } else {
                self.program.as_ptr()
            },
            vertex_count: self.positions.len() as u64 / 3,
            face_count: self.offsets.len().saturating_sub(1) as u64,
            loose_edge_count: self.loose.len() as u64 / 2,
            split_edge_count: self.split.len() as u64 / 2,
            program_length: self.program.len() as u32,
            flags: if self.group { PART_GROUP } else { 0 },
            descendants: self.descendants,
            reserved: 0,
            weld_distance: 1e-6,
            sharp_angle: 40f64.to_radians(),
            dissolve_angle: 1e-3,
        }
    }
}

struct Request {
    scene: CString,
    name: CString,
    _owned: Vec<Part>, // the buffers `parts` point into (heap data does not move)
    parts: Vec<MeshPart>,
}

impl Request {
    fn new(parts: &[Part]) -> Self {
        let owned = parts.to_vec();
        let raw = owned.iter().map(Part::raw).collect();
        Self {
            scene: CString::new("Scene").unwrap(),
            name: CString::new("Box1").unwrap(),
            _owned: owned,
            parts: raw,
        }
    }
    fn raw(&self) -> MeshRequest {
        MeshRequest {
            version: VERSION,
            size: std::mem::size_of::<MeshRequest>() as u32,
            scene: self.scene.as_ptr(),
            name: self.name.as_ptr(),
            faceless_collection: std::ptr::null(),
            parts: self.parts.as_ptr(),
            transform: std::ptr::null(),
            part_count: self.parts.len() as u64,
            mode: MODE_CREATE,
            flags: 0,
        }
    }
}

fn check(request: &MeshRequest) -> i32 {
    unsafe { nh_scene_mesh_check(request) }
}

fn check_part(part: &Part) -> i32 {
    check(&Request::new(std::slice::from_ref(part)).raw())
}

#[test]
fn layout_matches_the_c_header() {
    assert_eq!(std::mem::size_of::<MeshPart>(), 144);
    assert_eq!(std::mem::offset_of!(MeshPart, vertex_count), 72);
    assert_eq!(std::mem::offset_of!(MeshPart, program_length), 104);
    assert_eq!(std::mem::offset_of!(MeshPart, weld_distance), 120);
    assert_eq!(std::mem::size_of::<MeshRequest>(), 64);
    assert_eq!(std::mem::offset_of!(MeshRequest, part_count), 48);
    assert_eq!(std::mem::offset_of!(MeshRequest, mode), 56);
    assert_eq!(
        std::mem::size_of::<PublishResult>(),
        24 + 2 * (NAME_MAX + 1)
    );
    assert_eq!(
        std::mem::offset_of!(PublishResult, mesh_name),
        24 + NAME_MAX + 1
    );
}

#[test]
fn every_display_producer_shape_is_admitted() {
    assert_eq!(check_part(&Part::tetra()), OK);
    assert_eq!(check_part(&Part::polyline()), OK);
    // A point: one vertex, nothing else. An empty text: nothing at all.
    let point = Part {
        positions: vec![1., 2., 3.],
        loose: vec![],
        ..Part::polyline()
    };
    assert_eq!(check_part(&point), OK);
    let empty = Part {
        positions: vec![],
        ..point.clone()
    };
    assert_eq!(check_part(&empty), OK);
    // Quads, n-gons and faces the host will skip (too short, repeated) are the host's.
    let mut mixed = Part::tetra();
    mixed.offsets = vec![0, 4, 6, 9];
    mixed.indices = vec![0, 1, 2, 3, 0, 1, 0, 0, 1];
    mixed.split.clear();
    assert_eq!(check_part(&mixed), OK);
    // The weld-and-split-by-angle program, text's dissolve and a picture's UVs.
    let mut welded = Part::tetra();
    welded.split.clear();
    welded.program = vec![
        OP_RECALC_NORMALS,
        OP_RECALC_NORMALS,
        OP_WELD,
        OP_SPLIT_SHARP,
        OP_RECALC_NORMALS,
        OP_SHADE_SMOOTH,
    ];
    assert_eq!(check_part(&welded), OK);
    let mut text = Part::tetra();
    text.program = vec![OP_DISSOLVE_FLAT];
    assert_eq!(check_part(&text), OK);
    let mut picture = Part::tetra();
    picture.frame = Some([0., 0., 0., 1., 0., 0., 0., 1., 0.]);
    picture.program.push(OP_FRAME_UV);
    assert_eq!(check_part(&picture), OK);
}

#[test]
fn a_block_composition_tree_is_admitted_and_a_broken_one_refused() {
    let mut inner = Part::tetra();
    inner.matrix = Some([
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 5., 0., 0., 1.,
    ]);
    // root{ tetra, group{ tetra(matrix), polyline }, polyline }
    let mut nested = Part::group(2);
    nested.matrix = inner.matrix;
    let tree = [
        Part::group(5),
        Part::tetra(),
        nested.clone(),
        inner.clone(),
        Part::polyline(),
        Part::polyline(),
    ];
    assert_eq!(check(&Request::new(&tree).raw()), OK);
    // The root must span every part and carry no matrix.
    let mut short = tree.clone();
    short[0].descendants = 4;
    assert_eq!(check(&Request::new(&short).raw()), MALFORMED);
    let mut moved_root = tree.clone();
    moved_root[0].matrix = inner.matrix;
    assert_eq!(check(&Request::new(&moved_root).raw()), MALFORMED);
    // A subtree may not run past its parent's end, nor a mesh part have descendants.
    let mut overrun = tree.clone();
    overrun[2].descendants = 4;
    assert_eq!(check(&Request::new(&overrun).raw()), MALFORMED);
    let mut leafy = tree.clone();
    leafy[1].descendants = 1;
    assert_eq!(check(&Request::new(&leafy).raw()), MALFORMED);
    // A group carries no mesh data; a matrix must be finite.
    let mut fat = tree.clone();
    fat[2].positions = vec![0., 0., 0.];
    assert_eq!(check(&Request::new(&fat).raw()), MALFORMED);
    let mut bad = tree.clone();
    bad[3].matrix.as_mut().unwrap()[12] = f32::NAN;
    assert_eq!(check(&Request::new(&bad).raw()), MALFORMED);
    // Two roots in one request are not one tree.
    let two = [Part::tetra(), Part::tetra()];
    assert_eq!(check(&Request::new(&two).raw()), MALFORMED);
}

#[test]
fn null_version_size_flags_and_reserved_are_refused() {
    assert_eq!(unsafe { nh_scene_mesh_check(std::ptr::null()) }, MALFORMED);
    let r = Request::new(&[Part::tetra()]);
    let mut m = r.raw();
    m.version = 2;
    assert_eq!(check(&m), VERSION_MISMATCH);
    let mut m = r.raw();
    m.size -= 8;
    assert_eq!(check(&m), MALFORMED);
    let mut m = r.raw();
    m.flags = 2;
    assert_eq!(check(&m), MALFORMED);
    let mut m = r.raw();
    m.mode = 2;
    assert_eq!(check(&m), MALFORMED);
    let mut m = r.raw();
    m.part_count = 0;
    assert_eq!(check(&m), MALFORMED);
    let mut m = r.raw();
    m.parts = std::ptr::null();
    assert_eq!(check(&m), MALFORMED);
    for mutate in [
        |p: &mut MeshPart| p.version = 2,
        |p: &mut MeshPart| p.size -= 8,
        |p: &mut MeshPart| p.flags = 2,
        |p: &mut MeshPart| p.reserved = 1,
    ] {
        let mut r = Request::new(&[Part::tetra()]);
        mutate(&mut r.parts[0]);
        let expected = if r.parts[0].version != VERSION {
            VERSION_MISMATCH
        } else {
            MALFORMED
        };
        assert_eq!(check(&r.raw()), expected);
    }
}

#[test]
fn names_follow_the_mode() {
    let mut r = Request::new(&[Part::tetra()]);
    let mut m = r.raw();
    m.scene = std::ptr::null();
    assert_eq!(check(&m), MALFORMED);
    let mut m = r.raw();
    m.name = std::ptr::null();
    assert_eq!(check(&m), MALFORMED);
    let curves = CString::new("narwhal_curves").unwrap();
    let mut m = r.raw();
    m.faceless_collection = curves.as_ptr();
    assert_eq!(check(&m), OK);
    // A replacement names only the object: no scene, no collection.
    m.mode = MODE_REPLACE;
    assert_eq!(check(&m), MALFORMED);
    m.faceless_collection = std::ptr::null();
    assert_eq!(check(&m), MALFORMED);
    m.scene = std::ptr::null();
    assert_eq!(check(&m), OK);
    r.name = CString::new("").unwrap();
    assert_eq!(check(&r.raw()), MALFORMED);
    r.name = CString::new(vec![b'a'; NAME_MAX]).unwrap();
    assert_eq!(check(&r.raw()), OK);
    r.name = CString::new(vec![b'a'; NAME_MAX + 1]).unwrap();
    assert_eq!(check(&r.raw()), MALFORMED);
    r.name = CString::new(vec![0xff, b'a']).unwrap();
    assert_eq!(check(&r.raw()), MALFORMED);
    r.name = CString::new("Kreis \u{00e9}1").unwrap();
    assert_eq!(check(&r.raw()), OK);
    // An unterminated name is never read beyond NAME_MAX + 1 bytes.
    let long = vec![b'a' as c_char; NAME_MAX + 1];
    let mut m = r.raw();
    m.name = long.as_ptr();
    assert_eq!(check(&m), MALFORMED);
}

#[test]
fn missing_pointers_and_broken_offsets_are_refused() {
    for mutate in [
        |p: &mut MeshPart| p.positions = std::ptr::null(),
        |p: &mut MeshPart| p.face_offsets = std::ptr::null(),
        |p: &mut MeshPart| p.face_indices = std::ptr::null(),
        |p: &mut MeshPart| p.split_edges = std::ptr::null(),
        |p: &mut MeshPart| p.program = std::ptr::null(),
        |p: &mut MeshPart| p.loose_edge_count = 1,
    ] {
        let mut r = Request::new(&[Part::tetra()]);
        mutate(&mut r.parts[0]);
        assert_eq!(check(&r.raw()), MALFORMED);
    }
    let mut p = Part::tetra();
    p.offsets[0] = 1;
    assert_eq!(check_part(&p), MALFORMED);
    let mut p = Part::tetra();
    p.offsets[2] = 2;
    assert_eq!(check_part(&p), MALFORMED);
}

#[test]
fn counts_beyond_the_runtime_index_range_are_capacity() {
    for mutate in [
        |p: &mut MeshPart| p.vertex_count = MAX_VERTICES + 1,
        |p: &mut MeshPart| p.face_count = MAX_CORNERS + 1,
        |p: &mut MeshPart| p.loose_edge_count = MAX_CORNERS + 1,
        |p: &mut MeshPart| p.split_edge_count = MAX_CORNERS + 1,
    ] {
        let mut r = Request::new(&[Part::tetra()]);
        mutate(&mut r.parts[0]);
        assert_eq!(check(&r.raw()), CAPACITY);
    }
    let r = Request::new(&[Part::tetra()]);
    let mut m = r.raw();
    m.part_count = MAX_PARTS + 1;
    assert_eq!(check(&m), CAPACITY);
}

#[test]
fn positions_must_survive_single_precision() {
    for bad in [f64::NAN, f64::INFINITY, -f64::INFINITY, 1e39, -1e39] {
        let mut p = Part::tetra();
        p.positions[4] = bad;
        assert_eq!(check_part(&p), MALFORMED, "{bad}");
    }
    let mut p = Part::tetra();
    p.positions[4] = f32::MAX as f64;
    assert_eq!(check_part(&p), OK);
}

#[test]
fn indices_out_of_range_and_collapsed_edges_are_refused() {
    let mut p = Part::tetra();
    p.indices[5] = 4;
    assert_eq!(check_part(&p), MALFORMED);
    let mut p = Part::tetra();
    p.split[11] = 4;
    assert_eq!(check_part(&p), MALFORMED);
    let mut p = Part::tetra();
    p.split[1] = 0;
    assert_eq!(check_part(&p), MALFORMED);
    let mut p = Part::polyline();
    p.loose[3] = 3;
    assert_eq!(check_part(&p), MALFORMED);
    let mut p = Part::polyline();
    p.loose[1] = 0;
    assert_eq!(check_part(&p), MALFORMED);
}

#[test]
fn programs_are_known_bounded_and_ordered() {
    let mut p = Part::tetra();
    p.program.push(99);
    assert_eq!(check_part(&p), MALFORMED);
    let mut p = Part::tetra();
    p.program = vec![OP_SHADE_SMOOTH; PROGRAM_MAX as usize + 1];
    assert_eq!(check_part(&p), MALFORMED);
    // Listed edges name construction-time vertices: a weld or dissolve before them is not.
    for remover in [OP_WELD, OP_DISSOLVE_FLAT] {
        let mut p = Part::tetra();
        p.program = vec![remover, OP_SPLIT_LISTED];
        assert_eq!(check_part(&p), MALFORMED);
        p.program = vec![OP_SPLIT_LISTED, remover];
        assert_eq!(check_part(&p), OK);
    }
    // A frame and its UV step come together; parameters are finite.
    let mut p = Part::tetra();
    p.program.push(OP_FRAME_UV);
    assert_eq!(check_part(&p), MALFORMED);
    let mut p = Part::tetra();
    p.frame = Some([0.; 9]);
    assert_eq!(check_part(&p), MALFORMED);
    p.program.push(OP_FRAME_UV);
    assert_eq!(check_part(&p), OK);
    p.frame.as_mut().unwrap()[4] = f64::INFINITY;
    assert_eq!(check_part(&p), MALFORMED);
    for (op, mutate) in [
        (
            OP_WELD,
            (|m: &mut MeshPart| m.weld_distance = -1.0) as fn(&mut MeshPart),
        ),
        (OP_WELD, |m: &mut MeshPart| m.weld_distance = f64::NAN),
        (OP_SPLIT_SHARP, |m: &mut MeshPart| m.sharp_angle = f64::NAN),
        (OP_DISSOLVE_FLAT, |m: &mut MeshPart| m.dissolve_angle = -1.0),
    ] {
        let mut p = Part::tetra();
        p.program = vec![op];
        let mut r = Request::new(&[p]);
        assert_eq!(check(&r.raw()), OK);
        mutate(&mut r.parts[0]);
        assert_eq!(check(&r.raw()), MALFORMED);
    }
}

#[test]
fn a_transform_must_be_finite() {
    let r = Request::new(&[Part::polyline()]);
    let mut matrix = [0f32; 16];
    matrix[0] = 1.0;
    let mut m = r.raw();
    m.transform = matrix.as_ptr();
    assert_eq!(check(&m), OK);
    matrix[5] = f32::INFINITY;
    let mut m = r.raw();
    m.transform = matrix.as_ptr();
    assert_eq!(check(&m), MALFORMED);
}

#[test]
fn frame_uv_is_the_picture_solve() {
    // The cases `pure_core::picture_frame::uv_of` is tested with.
    let axis = [0., 0., 0., 10., 0., 0., 0., 5., 0.];
    assert_eq!(frame_uv(&axis, [10., 5., 0.]), Some([1.0, 1.0]));
    assert_eq!(frame_uv(&axis, [5., 2.5, 99.]), Some([0.5, 0.5]));
    let sheared = [1., 2., 3., 10., 0., 0., 4., 5., 0.];
    let uv = frame_uv(&sheared, [6.5, 5.75, 3.0]).unwrap();
    assert!((uv[0] - 0.25).abs() < 1e-12 && (uv[1] - 0.75).abs() < 1e-12);
    let degenerate = [0., 0., 0., 1., 0., 0., 2., 0., 0.];
    assert_eq!(frame_uv(&degenerate, [1., 1., 1.]), Some([0.0, 0.0]));
    assert_eq!(frame_uv(&axis, [f64::NAN, 0., 0.]), None);
    let mut out = [9.0f64; 2];
    let p = [10., 5., 0.];
    assert_eq!(
        unsafe { nh_scene_frame_uv(axis.as_ptr(), p.as_ptr(), out.as_mut_ptr()) },
        OK
    );
    assert_eq!(out, [1.0, 1.0]);
    let nan = [f64::NAN, 0., 0.];
    assert_eq!(
        unsafe { nh_scene_frame_uv(axis.as_ptr(), nan.as_ptr(), out.as_mut_ptr()) },
        FAILED
    );
    assert_eq!(
        unsafe { nh_scene_frame_uv(std::ptr::null(), p.as_ptr(), out.as_mut_ptr()) },
        MALFORMED
    );
}

#[test]
fn the_scene_statuses_are_distinct_from_every_other_status() {
    for other in [
        OK,
        MALFORMED,
        VERSION_MISMATCH,
        CAPACITY,
        STALE,
        BUSY,
        FAILED,
        7,
        8,
    ] {
        assert_ne!(EMPTY, other);
        assert_ne!(NEEDS_COLLECTION, other);
    }
    assert_ne!(EMPTY, NEEDS_COLLECTION);
}
