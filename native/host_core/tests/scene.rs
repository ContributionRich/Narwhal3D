use narwhal_host_core::{scene::*, *};
use std::ffi::{c_char, CString};

struct Request {
    scene: CString,
    name: CString,
    positions: Vec<f64>,
    triangles: Vec<u32>,
    edges: Vec<u32>,
}

impl Request {
    /// A unit right-angled tetrahedron with its six real edges.
    fn tetra() -> Self {
        Self {
            scene: CString::new("Scene").unwrap(),
            name: CString::new("Box1").unwrap(),
            positions: vec![0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1.],
            triangles: vec![0, 2, 1, 0, 1, 3, 1, 2, 3, 0, 3, 2],
            edges: vec![0, 1, 0, 2, 0, 3, 1, 2, 1, 3, 2, 3],
        }
    }
    fn mesh(&self) -> DisplayMesh {
        DisplayMesh {
            version: VERSION,
            size: std::mem::size_of::<DisplayMesh>() as u32,
            scene: self.scene.as_ptr(),
            name: self.name.as_ptr(),
            positions: self.positions.as_ptr(),
            triangles: self.triangles.as_ptr(),
            edges: if self.edges.is_empty() {
                std::ptr::null()
            } else {
                self.edges.as_ptr()
            },
            vertex_count: self.positions.len() as u64 / 3,
            triangle_count: self.triangles.len() as u64 / 3,
            edge_count: self.edges.len() as u64 / 2,
            flags: 0,
            reserved: 0,
        }
    }
}

fn check(mesh: &DisplayMesh) -> i32 {
    unsafe { nh_scene_display_mesh_check(mesh) }
}

#[test]
fn layout_matches_the_c_header() {
    assert_eq!(std::mem::size_of::<DisplayMesh>(), 80);
    assert_eq!(std::mem::offset_of!(DisplayMesh, positions), 24);
    assert_eq!(std::mem::offset_of!(DisplayMesh, vertex_count), 48);
    assert_eq!(std::mem::offset_of!(DisplayMesh, flags), 72);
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
fn a_well_formed_display_mesh_is_admitted_with_or_without_real_edges() {
    let mut r = Request::tetra();
    assert_eq!(check(&r.mesh()), OK);
    r.edges.clear();
    assert_eq!(check(&r.mesh()), OK);
    // Degenerate and repeated triangles are the host's to skip, as the Python path does.
    r.triangles.extend([0, 0, 1, 0, 2, 1]);
    assert_eq!(check(&r.mesh()), OK);
}

#[test]
fn null_version_size_flags_and_reserved_are_refused() {
    assert_eq!(
        unsafe { nh_scene_display_mesh_check(std::ptr::null()) },
        MALFORMED
    );
    let r = Request::tetra();
    let mut m = r.mesh();
    m.version = 2;
    assert_eq!(check(&m), VERSION_MISMATCH);
    let mut m = r.mesh();
    m.size -= 8;
    assert_eq!(check(&m), MALFORMED);
    let mut m = r.mesh();
    m.flags = 1;
    assert_eq!(check(&m), MALFORMED);
    let mut m = r.mesh();
    m.reserved = 1;
    assert_eq!(check(&m), MALFORMED);
}

#[test]
fn names_must_be_present_utf8_and_within_the_runtime_limit() {
    let mut r = Request::tetra();
    let mut m = r.mesh();
    m.scene = std::ptr::null();
    assert_eq!(check(&m), MALFORMED);
    let mut m = r.mesh();
    m.name = std::ptr::null();
    assert_eq!(check(&m), MALFORMED);
    r.name = CString::new("").unwrap();
    assert_eq!(check(&r.mesh()), MALFORMED);
    r.name = CString::new(vec![b'a'; NAME_MAX]).unwrap();
    assert_eq!(check(&r.mesh()), OK);
    r.name = CString::new(vec![b'a'; NAME_MAX + 1]).unwrap();
    assert_eq!(check(&r.mesh()), MALFORMED);
    r.name = CString::new(vec![0xff, b'a']).unwrap();
    assert_eq!(check(&r.mesh()), MALFORMED);
    r.name = CString::new("Kreis \u{00e9}1").unwrap();
    assert_eq!(check(&r.mesh()), OK);
    // An unterminated name is never read beyond NAME_MAX + 1 bytes.
    let long = vec![b'a' as c_char; NAME_MAX + 1];
    let mut m = Request::tetra().mesh();
    m.name = long.as_ptr();
    assert_eq!(check(&m), MALFORMED);
}

#[test]
fn empty_buffers_and_missing_pointers_are_refused() {
    let r = Request::tetra();
    for mutate in [
        |m: &mut DisplayMesh| m.vertex_count = 0,
        |m: &mut DisplayMesh| m.triangle_count = 0,
        |m: &mut DisplayMesh| m.positions = std::ptr::null(),
        |m: &mut DisplayMesh| m.triangles = std::ptr::null(),
        |m: &mut DisplayMesh| m.edges = std::ptr::null(),
    ] {
        let mut m = r.mesh();
        mutate(&mut m);
        assert_eq!(check(&m), MALFORMED);
    }
}

#[test]
fn counts_beyond_the_runtime_index_range_are_capacity() {
    let r = Request::tetra();
    let mut m = r.mesh();
    m.vertex_count = MAX_VERTICES + 1;
    assert_eq!(check(&m), CAPACITY);
    let mut m = r.mesh();
    m.triangle_count = MAX_TRIANGLES + 1;
    assert_eq!(check(&m), CAPACITY);
    let mut m = r.mesh();
    m.edge_count = MAX_TRIANGLES * 3 + 1;
    assert_eq!(check(&m), CAPACITY);
}

#[test]
fn positions_must_survive_single_precision() {
    for bad in [f64::NAN, f64::INFINITY, -f64::INFINITY, 1e39, -1e39] {
        let mut r = Request::tetra();
        r.positions[4] = bad;
        assert_eq!(check(&r.mesh()), MALFORMED, "{bad}");
    }
    let mut r = Request::tetra();
    r.positions[4] = f32::MAX as f64;
    assert_eq!(check(&r.mesh()), OK);
}

#[test]
fn indices_out_of_range_and_collapsed_edges_are_refused() {
    let mut r = Request::tetra();
    r.triangles[5] = 4;
    assert_eq!(check(&r.mesh()), MALFORMED);
    let mut r = Request::tetra();
    r.edges[11] = 4;
    assert_eq!(check(&r.mesh()), MALFORMED);
    let mut r = Request::tetra();
    r.edges[0] = 4;
    assert_eq!(check(&r.mesh()), MALFORMED);
    let mut r = Request::tetra();
    r.edges[1] = 0;
    assert_eq!(check(&r.mesh()), MALFORMED);
}

#[test]
fn the_empty_status_is_distinct_from_every_other_status() {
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
    }
}
