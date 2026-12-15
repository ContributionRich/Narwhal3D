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
    // A mesh-only publication names only the mesh, like a replacement.
    m.mode = MODE_MESH;
    assert_eq!(check(&m), OK);
    m.faceless_collection = curves.as_ptr();
    assert_eq!(check(&m), MALFORMED);
    m.mode = 3;
    m.faceless_collection = std::ptr::null();
    assert_eq!(check(&m), MALFORMED);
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

// ---- S2: properties, shared-mesh objects, removal, the app-drawn collection ----

struct Prop {
    holder: CString,
    property: CString,
    text: Option<CString>,
    matrix: Option<[f32; 16]>,
    number: f64,
    owner_type: u32,
    kind: u32,
    flag: u32,
}

impl Prop {
    fn new(owner_type: u32, property: &str, kind: u32) -> Self {
        Self {
            holder: CString::new("Box1").unwrap(),
            property: CString::new(property).unwrap(),
            text: None,
            matrix: None,
            number: 0.0,
            owner_type,
            kind,
            flag: 0,
        }
    }
    fn raw(&self) -> Property {
        Property {
            version: VERSION,
            size: std::mem::size_of::<Property>() as u32,
            holder: self.holder.as_ptr(),
            property: self.property.as_ptr(),
            text: self.text.as_ref().map_or(std::ptr::null(), |t| t.as_ptr()),
            matrix: self
                .matrix
                .as_ref()
                .map_or(std::ptr::null(), |m| m.as_ptr()),
            number: self.number,
            owner_type: self.owner_type,
            kind: self.kind,
            flag: self.flag,
            reserved: 0,
        }
    }
}

fn check_props(props: &[Prop]) -> i32 {
    let raw: Vec<Property> = props.iter().map(Prop::raw).collect();
    unsafe { nh_scene_property_check(raw.as_ptr(), raw.len() as u64) }
}

fn identity() -> [f32; 16] {
    let mut m = [0f32; 16];
    for i in 0..4 {
        m[i * 5] = 1.0;
    }
    m
}

#[test]
fn s2_layouts_match_the_c_header() {
    assert_eq!(std::mem::size_of::<Property>(), 64);
    assert_eq!(std::mem::offset_of!(Property, number), 40);
    assert_eq!(std::mem::offset_of!(Property, owner_type), 48);
    assert_eq!(std::mem::size_of::<ObjectNew>(), 40);
    assert_eq!(std::mem::size_of::<Remove>(), 32);
    assert_eq!(std::mem::size_of::<Collection>(), 32);
}

#[test]
fn the_display_properties_are_admitted() {
    let mut batch = vec![];
    for &(holder, name) in ALLOWED_BOOLEANS {
        let mut p = Prop::new(holder, name, VALUE_BOOL);
        p.flag = 1;
        batch.push(p);
    }
    let mut m = Prop::new(OWNER_OBJECT, "matrix_world", VALUE_MATRIX);
    m.matrix = Some(identity());
    batch.push(m);
    let mut b = Prop::new(OWNER_OBJECT, "narwhal_picture", VALUE_IDP_BOOL);
    b.flag = 1;
    batch.push(b);
    let mut i = Prop::new(OWNER_OBJECT, "narwhal_instance_layer", VALUE_IDP_INT);
    i.number = -3.0;
    batch.push(i);
    let mut d = Prop::new(
        OWNER_MESH,
        "narwhal_curve_display_tolerance",
        VALUE_IDP_DOUBLE,
    );
    d.number = 0.0125;
    batch.push(d);
    let mut s = Prop::new(
        OWNER_OBJECT,
        "narwhal_instance_definition",
        VALUE_IDP_STRING,
    );
    s.text = Some(CString::new("11111111-1111-1111-1111-111111111111").unwrap());
    batch.push(s);
    assert_eq!(check_props(&batch), OK);
}

#[test]
fn other_properties_and_ill_formed_values_are_refused() {
    let refused = |p: Prop| assert_eq!(check_props(&[p]), MALFORMED);
    // Not on the allowlist, or on the wrong owner.
    refused(Prop::new(OWNER_OBJECT, "hide_select", VALUE_BOOL));
    refused(Prop::new(OWNER_MESH, "hide_viewport", VALUE_BOOL));
    refused(Prop::new(OWNER_MESH, "matrix_world", VALUE_MATRIX));
    refused(Prop::new(OWNER_COLLECTION, "k", VALUE_IDP_INT));
    // The only matrix the display writes is the object's world matrix.
    let mut p = Prop::new(OWNER_OBJECT, "matrix_basis", VALUE_MATRIX);
    p.matrix = Some(identity());
    refused(p);
    // A boolean is 0 or 1; a matrix is present and finite.
    let mut p = Prop::new(OWNER_OBJECT, "show_wire", VALUE_BOOL);
    p.flag = 2;
    refused(p);
    let mut p = Prop::new(OWNER_OBJECT, "show_wire", VALUE_BOOL);
    p.matrix = Some(identity()); // a value of another kind riding along
    refused(p);
    refused(Prop::new(OWNER_OBJECT, "matrix_world", VALUE_MATRIX));
    let mut p = Prop::new(OWNER_OBJECT, "matrix_world", VALUE_MATRIX);
    let mut m = identity();
    m[13] = f32::NAN;
    p.matrix = Some(m);
    refused(p);
    // Integers are whole 32-bit values; doubles finite; strings present and bounded.
    for bad in [0.5, 2147483648.0, f64::NAN] {
        let mut p = Prop::new(OWNER_OBJECT, "k", VALUE_IDP_INT);
        p.number = bad;
        refused(p);
    }
    let mut p = Prop::new(OWNER_MESH, "k", VALUE_IDP_DOUBLE);
    p.number = f64::INFINITY;
    refused(p);
    refused(Prop::new(OWNER_OBJECT, "k", VALUE_IDP_STRING));
    let mut p = Prop::new(OWNER_OBJECT, "k", VALUE_IDP_STRING);
    p.text = Some(CString::new(vec![b'x'; IDP_STRING_MAX + 1]).unwrap());
    refused(p);
    let mut p = Prop::new(OWNER_OBJECT, "k", VALUE_IDP_STRING);
    p.text = Some(CString::new("").unwrap());
    assert_eq!(check_props(&[p]), OK);
    // Keys fit the runtime's ID-property name; values do not leak into other kinds.
    refused(Prop::new(
        OWNER_OBJECT,
        &"k".repeat(IDP_NAME_MAX + 1),
        VALUE_IDP_BOOL,
    ));
    assert_eq!(
        check_props(&[Prop::new(
            OWNER_OBJECT,
            &"k".repeat(IDP_NAME_MAX),
            VALUE_IDP_BOOL
        )]),
        OK
    );
    let mut p = Prop::new(OWNER_OBJECT, "hide_render", VALUE_BOOL);
    p.number = 1.0;
    refused(p);
    refused(Prop::new(OWNER_OBJECT, "k", 99));
    // One bad entry refuses the whole batch; an empty batch is malformed.
    let good = Prop::new(OWNER_OBJECT, "hide_render", VALUE_BOOL);
    assert_eq!(
        check_props(&[good, Prop::new(OWNER_OBJECT, "hide_select", VALUE_BOOL)]),
        MALFORMED
    );
    assert_eq!(
        unsafe { nh_scene_property_check(std::ptr::null(), 0) },
        MALFORMED
    );
    let mut raw = Prop::new(OWNER_OBJECT, "hide_render", VALUE_BOOL).raw();
    raw.version = 2;
    assert_eq!(
        unsafe { nh_scene_property_check(&raw, 1) },
        VERSION_MISMATCH
    );
}

#[test]
fn object_removal_and_collection_requests_are_checked() {
    let scene = CString::new("Scene").unwrap();
    let name = CString::new("Bolt.001").unwrap();
    let mesh = CString::new("Bolt").unwrap();
    let mut new = ObjectNew {
        version: VERSION,
        size: std::mem::size_of::<ObjectNew>() as u32,
        scene: scene.as_ptr(),
        name: name.as_ptr(),
        mesh: mesh.as_ptr(),
        data_code: 0,
    };
    assert_eq!(unsafe { nh_scene_object_new_check(&new) }, OK);
    // Curve and camera data may be shared too; nothing else.
    for (code, status) in [(ID_CU, OK), (ID_CA, OK), (ID_MA, MALFORMED), (1, MALFORMED)] {
        new.data_code = u64::from(code);
        assert_eq!(unsafe { nh_scene_object_new_check(&new) }, status, "{code}");
    }
    new.data_code = 0;
    new.mesh = std::ptr::null();
    assert_eq!(unsafe { nh_scene_object_new_check(&new) }, MALFORMED);

    // Rigid display-mesh clone (#493): layout, names, rigid-motion acceptance,
    // pure-translation detection, and refusal of scaled/mirrored/sheared matrices.
    assert_eq!(std::mem::size_of::<MeshClone>(), 56);
    assert_eq!(std::mem::offset_of!(MeshClone, source_object), 16);
    assert_eq!(std::mem::offset_of!(MeshClone, transform), 40);
    assert_eq!(std::mem::offset_of!(MeshClone, flags), 48);
    let curves = CString::new("narwhal_curves").unwrap();
    let translate: [f32; 16] = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., -7., 2., 3., 1.,
    ];
    let rot90_z: [f32; 16] = [
        0., 1., 0., 0., -1., 0., 0., 0., 0., 0., 1., 0., 5., 0., 0., 1.,
    ];
    let scaled: [f32; 16] = [
        2., 0., 0., 0., 0., 2., 0., 0., 0., 0., 2., 0., 0., 0., 0., 1.,
    ];
    let mirrored: [f32; 16] = [
        -1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    let sheared: [f32; 16] = [
        1., 0., 0., 0., 0.25, 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    let projective: [f32; 16] = [
        1., 0., 0., 0.1, 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    let nonfinite: [f32; 16] = [
        1.,
        0.,
        0.,
        0.,
        0.,
        1.,
        0.,
        0.,
        0.,
        0.,
        1.,
        0.,
        f32::NAN,
        0.,
        0.,
        1.,
    ];
    let mut clone = MeshClone {
        version: VERSION,
        size: std::mem::size_of::<MeshClone>() as u32,
        scene: scene.as_ptr(),
        source_object: mesh.as_ptr(),
        name: name.as_ptr(),
        faceless_collection: curves.as_ptr(),
        transform: std::ptr::null(),
        flags: 0,
        reserved: 0,
    };
    assert_eq!(
        unsafe { nh_scene_mesh_clone_check(std::ptr::null()) },
        MALFORMED
    );
    assert_eq!(unsafe { nh_scene_mesh_clone_check(&clone) }, OK);
    assert_eq!(
        unsafe { nh_scene_mesh_clone_is_pure_translation(std::ptr::null()) },
        1
    );
    clone.faceless_collection = std::ptr::null();
    clone.transform = translate.as_ptr();
    assert_eq!(unsafe { nh_scene_mesh_clone_check(&clone) }, OK);
    assert_eq!(
        unsafe { nh_scene_mesh_clone_is_pure_translation(translate.as_ptr()) },
        1
    );
    clone.transform = rot90_z.as_ptr();
    assert_eq!(unsafe { nh_scene_mesh_clone_check(&clone) }, OK);
    assert_eq!(
        unsafe { nh_scene_mesh_clone_is_pure_translation(rot90_z.as_ptr()) },
        0
    );
    for bad in [&scaled, &mirrored, &sheared, &projective, &nonfinite] {
        clone.transform = bad.as_ptr();
        assert_eq!(unsafe { nh_scene_mesh_clone_check(&clone) }, MALFORMED);
        assert_eq!(
            unsafe { nh_scene_mesh_clone_is_pure_translation(bad.as_ptr()) },
            0
        );
    }
    clone.transform = translate.as_ptr();
    clone.version = 2;
    assert_eq!(
        unsafe { nh_scene_mesh_clone_check(&clone) },
        VERSION_MISMATCH
    );
    clone.version = VERSION;
    clone.size -= 4;
    assert_eq!(unsafe { nh_scene_mesh_clone_check(&clone) }, MALFORMED);
    clone.size = std::mem::size_of::<MeshClone>() as u32;
    clone.flags = 1;
    assert_eq!(unsafe { nh_scene_mesh_clone_check(&clone) }, MALFORMED);
    clone.flags = 0;
    clone.reserved = 1;
    assert_eq!(unsafe { nh_scene_mesh_clone_check(&clone) }, MALFORMED);
    clone.reserved = 0;
    clone.source_object = std::ptr::null();
    assert_eq!(unsafe { nh_scene_mesh_clone_check(&clone) }, MALFORMED);

    let names = [name.as_ptr(), mesh.as_ptr()];
    let mut remove = Remove {
        version: VERSION,
        size: std::mem::size_of::<Remove>() as u32,
        objects: names.as_ptr(),
        count: 2,
        flags: REMOVE_ORPHAN_MESHES,
        reserved: 0,
    };
    assert_eq!(unsafe { nh_scene_remove_check(&remove) }, OK);
    // Mesh-only orphans qualify ORPHAN_MESHES; unused-mesh rollback stands alone.
    for (flags, status) in [
        (REMOVE_ORPHAN_MESHES | REMOVE_ORPHANS_MESH_ONLY, OK),
        (REMOVE_UNUSED_MESHES, OK),
        (REMOVE_ORPHANS_MESH_ONLY, MALFORMED),
        (REMOVE_UNUSED_MESHES | REMOVE_ORPHAN_MESHES, MALFORMED),
        (8, MALFORMED),
    ] {
        remove.flags = flags;
        assert_eq!(unsafe { nh_scene_remove_check(&remove) }, status, "{flags}");
    }
    remove.flags = 0;
    let holes = [name.as_ptr(), std::ptr::null()];
    remove.objects = holes.as_ptr();
    assert_eq!(unsafe { nh_scene_remove_check(&remove) }, MALFORMED);
    remove.count = BATCH_MAX + 1;
    assert_eq!(unsafe { nh_scene_remove_check(&remove) }, CAPACITY);

    let curves = CString::new("narwhal_curves").unwrap();
    let mut collection = Collection {
        version: VERSION,
        size: std::mem::size_of::<Collection>() as u32,
        scene: scene.as_ptr(),
        name: curves.as_ptr(),
        flags: COLLECTION_APP_DRAWN,
        reserved: 0,
    };
    assert_eq!(unsafe { nh_scene_collection_check(&collection) }, OK);
    collection.flags = 4;
    assert_eq!(unsafe { nh_scene_collection_check(&collection) }, MALFORMED);
}

#[test]
fn display_materials_are_a_layer_colour_or_a_picture_image() {
    let mesh = CString::new("Box").unwrap();
    let layer = CString::new("narwhal_layer_2").unwrap();
    let picture = CString::new("narwhal_picture:/tmp/a b.png").unwrap();
    let path = CString::new("/tmp/a b.png").unwrap();
    let windows = CString::new("C:\\pictures\\a.png").unwrap();
    let relative = CString::new("pictures/a.png").unwrap();
    let long = CString::new("x".repeat(PATH_MAX + 1)).unwrap();
    let base = Material {
        version: VERSION,
        size: std::mem::size_of::<Material>() as u32,
        mesh: mesh.as_ptr(),
        material: layer.as_ptr(),
        image: std::ptr::null(),
        color: [0.2, 0.4, 1.0, 1.0],
        kind: MATERIAL_LAYER,
        reserved: 0,
    };
    let check = |m: Material| unsafe { nh_scene_material_check(&m) };
    assert_eq!(check(base), OK);
    let pic = Material {
        material: picture.as_ptr(),
        image: path.as_ptr(),
        color: [0.0; 4],
        kind: MATERIAL_PICTURE,
        ..base
    };
    assert_eq!(check(pic), OK);
    assert_eq!(
        check(Material {
            image: windows.as_ptr(),
            ..pic
        }),
        OK
    );
    for bad in [
        Material {
            color: [f64::NAN, 0.0, 0.0, 1.0],
            ..base
        },
        Material {
            color: [1.5, 0.0, 0.0, 1.0],
            ..base
        },
        Material {
            image: path.as_ptr(),
            ..base
        },
        Material {
            color: [0.5, 0.0, 0.0, 0.0],
            ..pic
        },
        Material {
            image: std::ptr::null(),
            ..pic
        },
        Material {
            image: relative.as_ptr(),
            ..pic
        },
        Material {
            image: long.as_ptr(),
            ..pic
        },
        Material {
            material: long.as_ptr(),
            ..base
        },
        Material {
            mesh: std::ptr::null(),
            ..base
        },
        Material { kind: 5, ..base },
        Material {
            kind: MATERIAL_APPEND_TO_MESH,
            ..base
        }, // appending carries no colour
        Material {
            reserved: 1,
            ..base
        },
        Material { size: 8, ..base },
    ] {
        assert_eq!(check(bad), MALFORMED);
    }
    assert_eq!(check(Material { version: 9, ..base }), VERSION_MISMATCH);
    assert_eq!(
        unsafe { nh_scene_material_check(std::ptr::null()) },
        MALFORMED
    );
}

#[test]
fn selection_writes_name_objects_and_an_optional_active() {
    let a = CString::new("Box").unwrap();
    let b = CString::new("Line 1").unwrap();
    let names = [a.as_ptr(), b.as_ptr()];
    let holes = [a.as_ptr(), std::ptr::null()];
    let base = Select {
        version: VERSION,
        size: std::mem::size_of::<Select>() as u32,
        deselect: names.as_ptr(),
        deselect_count: 2,
        select: names.as_ptr(),
        select_count: 1,
        active: a.as_ptr(),
        flags: SELECT_SET_ACTIVE,
        reserved: 0,
    };
    let check = |s: Select| unsafe { nh_scene_select_check(&s) };
    assert_eq!(check(base), OK);
    // Clearing the active object is explicit; an active name needs the flag.
    assert_eq!(
        check(Select {
            active: std::ptr::null(),
            ..base
        }),
        OK
    );
    assert_eq!(check(Select { flags: 0, ..base }), MALFORMED);
    assert_eq!(
        check(Select {
            flags: 0,
            active: std::ptr::null(),
            ..base
        }),
        OK
    );
    // Empty lists need no array; non-empty lists need every name.
    let empty = Select {
        deselect: std::ptr::null(),
        deselect_count: 0,
        select: std::ptr::null(),
        select_count: 0,
        ..base
    };
    assert_eq!(check(empty), OK);
    assert_eq!(
        check(Select {
            deselect: std::ptr::null(),
            ..base
        }),
        MALFORMED
    );
    assert_eq!(
        check(Select {
            select: holes.as_ptr(),
            select_count: 2,
            ..base
        }),
        MALFORMED
    );
    assert_eq!(
        check(Select {
            deselect_count: BATCH_MAX + 1,
            ..base
        }),
        CAPACITY
    );
    assert_eq!(check(Select { flags: 2, ..base }), MALFORMED);
    assert_eq!(
        check(Select {
            reserved: 1,
            ..base
        }),
        MALFORMED
    );
    assert_eq!(check(Select { version: 2, ..base }), VERSION_MISMATCH);
    assert_eq!(
        unsafe { nh_scene_select_check(std::ptr::null()) },
        MALFORMED
    );
}

#[test]
fn thumbnail_scene_requests_are_allowlisted_and_typed() {
    let scene = CString::new("Library thumbnail").unwrap();
    let ob = CString::new("Library thumbnail camera").unwrap();
    let path = |p: &str| CString::new(p).unwrap();
    let (engine, location, res, camera, cavity, filepath, select) = (
        path("render.engine"),
        path("location"),
        path("render.resolution_x"),
        path("camera"),
        path("display.shading.show_cavity"),
        path("render.filepath"),
        path("select"),
    );
    let text = CString::new("BLENDER_WORKBENCH").unwrap();
    let three = [1.0, 2.5, -3.0];
    let whole = [256.0];
    let flag = [1.0];
    let base = Rna {
        version: VERSION,
        size: std::mem::size_of::<Rna>() as u32,
        holder: scene.as_ptr(),
        path: engine.as_ptr(),
        text: text.as_ptr(),
        values: std::ptr::null(),
        owner_code: ID_SCE,
        kind: RNA_TEXT,
        value_count: 0,
        reserved: 0,
    };
    let floats = Rna {
        holder: ob.as_ptr(),
        path: location.as_ptr(),
        text: std::ptr::null(),
        values: three.as_ptr(),
        owner_code: ID_OB,
        kind: RNA_FLOAT,
        value_count: 3,
        ..base
    };
    let ints = Rna {
        path: res.as_ptr(),
        values: whole.as_ptr(),
        value_count: 1,
        holder: scene.as_ptr(),
        owner_code: ID_SCE,
        kind: RNA_INT,
        ..floats
    };
    let id = Rna {
        path: camera.as_ptr(),
        text: ob.as_ptr(),
        values: std::ptr::null(),
        value_count: 0,
        kind: RNA_ID,
        ..ints
    };
    let boolean = Rna {
        path: cavity.as_ptr(),
        values: flag.as_ptr(),
        value_count: 1,
        kind: RNA_BOOL,
        text: std::ptr::null(),
        ..ints
    };
    let check = |e: &[Rna]| unsafe { nh_scene_rna_check(e.as_ptr(), e.len() as u64) };
    assert_eq!(check(&[base, floats, ints, id, boolean]), OK);
    assert_eq!(
        check(&[Rna {
            text: std::ptr::null(),
            ..id
        }]),
        OK
    ); // `scene.camera = None`
    let half = [0.5];
    let nan = [f64::NAN, 0.0, 0.0];
    for bad in [
        Rna {
            path: select.as_ptr(),
            ..boolean
        }, // not a thumbnail path
        Rna {
            owner_code: ID_OB,
            ..base
        }, // right path, wrong owner
        Rna {
            values: half.as_ptr(),
            ..boolean
        }, // a bool is 0 or 1
        Rna {
            values: half.as_ptr(),
            ..ints
        }, // an int is whole
        Rna {
            values: nan.as_ptr(),
            ..floats
        }, // floats are storable
        Rna {
            value_count: 17,
            ..floats
        },
        Rna {
            values: three.as_ptr(),
            value_count: 3,
            ..base
        }, // text carries no numbers
        Rna { kind: 9, ..base },
        Rna {
            reserved: 1,
            ..base
        },
    ] {
        assert_eq!(check(&[base, bad]), MALFORMED);
    }
    assert_eq!(check(&[]), MALFORMED);
    let file = CString::new("/tmp/thumb.png").unwrap();
    assert_eq!(
        check(&[Rna {
            path: filepath.as_ptr(),
            text: file.as_ptr(),
            ..base
        }]),
        OK
    );

    let kind = CString::new("CURVE").unwrap();
    let new = DataNew {
        version: VERSION,
        size: std::mem::size_of::<DataNew>() as u32,
        name: ob.as_ptr(),
        kind: std::ptr::null(),
        code: ID_CA,
        reserved: 0,
    };
    let check_new = |d: DataNew| unsafe { nh_scene_data_new_check(&d) };
    assert_eq!(check_new(new), OK);
    assert_eq!(
        check_new(DataNew {
            code: ID_CU,
            kind: kind.as_ptr(),
            ..new
        }),
        OK
    );
    assert_eq!(check_new(DataNew { code: ID_CU, ..new }), MALFORMED);
    assert_eq!(
        check_new(DataNew {
            kind: kind.as_ptr(),
            ..new
        }),
        MALFORMED
    );
    assert_eq!(check_new(DataNew { code: ID_OB, ..new }), MALFORMED);

    let names = [ob.as_ptr(), scene.as_ptr()];
    let codes = [ID_OB, ID_SCE];
    let bad_codes = [ID_OB, 7];
    let remove = DataRemove {
        version: VERSION,
        size: std::mem::size_of::<DataRemove>() as u32,
        names: names.as_ptr(),
        codes: codes.as_ptr(),
        count: 2,
        reserved: 0,
    };
    let check_remove = |d: DataRemove| unsafe { nh_scene_data_remove_check(&d) };
    assert_eq!(check_remove(remove), OK);
    assert_eq!(
        check_remove(DataRemove {
            codes: bad_codes.as_ptr(),
            ..remove
        }),
        MALFORMED
    );
    assert_eq!(
        check_remove(DataRemove {
            codes: std::ptr::null(),
            ..remove
        }),
        MALFORMED
    );
    assert_eq!(
        check_remove(DataRemove {
            count: BATCH_MAX + 1,
            ..remove
        }),
        CAPACITY
    );

    let points = [0.0, 0.0, 0.0, 1.0, 2.0, 3.0];
    let wild = [0.0, 0.0, 0.0, 1e300, 0.0, 0.0];
    let lines = Polylines {
        version: VERSION,
        size: std::mem::size_of::<Polylines>() as u32,
        curve: ob.as_ptr(),
        points: points.as_ptr(),
        segments: 1,
        reserved: 0,
    };
    let check_lines = |p: Polylines| unsafe { nh_scene_polylines_check(&p) };
    assert_eq!(check_lines(lines), OK);
    assert_eq!(
        check_lines(Polylines {
            points: wild.as_ptr(),
            ..lines
        }),
        MALFORMED
    );
    assert_eq!(
        check_lines(Polylines {
            points: std::ptr::null(),
            ..lines
        }),
        MALFORMED
    );
    assert_eq!(
        check_lines(Polylines {
            segments: MAX_PARTS + 1,
            ..lines
        }),
        CAPACITY
    );

    let render = Render {
        version: VERSION,
        size: std::mem::size_of::<Render>() as u32,
        scene: scene.as_ptr(),
        flags: RENDER_WRITE_STILL,
        reserved: 0,
    };
    assert_eq!(unsafe { nh_scene_render_check(&render) }, OK);
    assert_eq!(
        unsafe { nh_scene_render_check(&Render { flags: 2, ..render }) },
        MALFORMED
    );
    assert_eq!(
        unsafe {
            nh_scene_render_check(&Render {
                scene: std::ptr::null(),
                ..render
            })
        },
        MALFORMED
    );
}
