//! Display-only tessellation of exact OCCT masters. No proxy input or document mutation.
//! Native decoding is for trusted local masters; isolate hostile inputs in a supervisor.
use std::{collections::HashSet, ffi::c_void};
pub type Point = [f64; 3];
#[derive(Debug, Clone, PartialEq)]
pub struct Error(pub String);
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug, Clone)]
pub struct Face {
    pub surface_type: u32,
    pub vertices: Vec<Point>,
    pub triangles: Vec<[u32; 3]>,
}
#[derive(Debug, Clone)]
pub struct Polyline {
    pub topology_index: u32,
    /// OCCT `BRep_Tool::IsClosed(edge, face)` for one of the edge's faces: a periodic
    /// surface's seam, not a real boundary. Always false for isocurves.
    pub seam: bool,
    pub points: Vec<Point>,
}
#[derive(Debug, Clone)]
pub struct Object {
    pub id: String,
    pub faces: Vec<Face>,
    pub edges: Vec<Polyline>,
    pub isos: Vec<Polyline>,
    /// Topological vertices in `TopExp::MapShapes` order.
    pub vertices: Vec<Point>,
}
impl Object {
    /// Unique exact B-rep boundaries only. Isocurves and face triangles are separate
    /// display layers and must never be promoted to topological edge wires.
    pub fn boundary_wires(&self) -> impl ExactSizeIterator<Item = &Polyline> {
        self.edges.iter()
    }
}
#[derive(Debug, Clone)]
pub struct Master {
    pub id: String,
    bytes: Vec<u8>,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl Master {
    pub fn from_bytes(id: impl Into<String>, bytes: &[u8]) -> Result<Self> {
        let id = id.into();
        if id.is_empty() || bytes.is_empty() || bytes.len() > 32 * 1024 * 1024 {
            return Err(Error("empty id/master or master exceeds 32 MiB".into()));
        }
        Ok(Self {
            id,
            bytes: bytes.to_vec(),
        })
    }
    /// The exact outward frame of a planar face in OCCT MapShapes order. No mesh read.
    pub fn face_plane(&self, index: u32) -> Result<Option<[Point; 4]>> {
        let mut frame = [[0.0; 3]; 4];
        // SAFETY: immutable byte input and twelve writable, contiguous doubles.
        let status = unsafe {
            hs_face_plane(
                self.bytes.as_ptr(),
                self.bytes.len(),
                index,
                frame.as_mut_ptr().cast(),
            )
        };
        match status {
            1 => Ok(Some(frame)),
            0 => Ok(None),
            _ => Err(Error("invalid exact master or face index".into())),
        }
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    /// Reuse geometry_core's validated recipe policy; unsupported recipes refuse by name.
    /// Supervised-only recipes remain refused (flags=0).
    pub fn from_recipe(id: impl Into<String>, json: &[u8]) -> Result<Self> {
        if json.is_empty() || json.len() > 32 * 1024 * 1024 {
            return Err(Error("invalid recipe length".into()));
        }
        if unsafe { narwhal_geometry_core_abi_version() } != 4
            || unsafe { narwhal_geometry_core_capabilities() } & (1 << 11) == 0
        {
            return Err(Error(
                "geometry_core ABI4 recipe capability required".into(),
            ));
        }
        let mut detail = [0u8; 2048];
        let invoke = |out: *mut u8, cap, detail: &mut [u8]| unsafe {
            narwhal_geometry_core_recipe_replay_v1(
                json.as_ptr(),
                json.len(),
                0,
                out,
                cap,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        let n = invoke(std::ptr::null_mut(), 0, &mut detail);
        if n <= 0 || n > 32 * 1024 * 1024 {
            return Err(Error(
                String::from_utf8_lossy(&detail)
                    .trim_end_matches('\0')
                    .into(),
            ));
        }
        let mut bytes = vec![0; n as usize];
        if invoke(bytes.as_mut_ptr(), bytes.len(), &mut detail) != n {
            return Err(Error("recipe fill failed".into()));
        }
        Self::from_bytes(id, &bytes)
    }
}
/// Host-provided conservative lower bound on world units per pixel over each object's
/// entire bounds. Orthographic: exact scale. Perspective: use nearest positive depth;
/// objects crossing the near plane must be clipped/refused by the caller.
#[derive(Debug, Clone, Copy)]
pub struct View {
    pub min_world_units_per_pixel: f64,
}
pub struct Scene {
    masters: Vec<Master>,
    pub objects: Vec<Object>,
}
impl Scene {
    pub fn load(masters: Vec<Master>) -> Result<Self> {
        let mut ids = HashSet::new();
        if masters.iter().map(|m| m.bytes.len()).sum::<usize>() > 64 * 1024 * 1024
            || masters.len() > 10000
            || masters
                .iter()
                .any(|m| m.id.is_empty() || !ids.insert(m.id.clone()))
        {
            return Err(Error(
                "empty/duplicate ids or scene object/byte budget exceeded".into(),
            ));
        }
        Ok(Self {
            masters,
            objects: vec![],
        })
    }
    pub fn masters(&self) -> &[Master] {
        &self.masters
    }
    /// Transactional refresh: errors leave the previous display intact.
    pub fn tess(
        &mut self,
        view: View,
        tolerance_px: f64,
        isos_per_direction: u32,
    ) -> Result<&[Object]> {
        let tol = view.min_world_units_per_pixel * tolerance_px;
        if !tol.is_finite()
            || tol < 1e-9
            || !tolerance_px.is_finite()
            || tolerance_px <= 0.0
            || view.min_world_units_per_pixel <= 0.0
            || isos_per_direction > 16
        {
            return Err(Error("invalid display tolerance/view/iso count".into()));
        }
        let objects = self
            .masters
            .iter()
            .map(|m| tess_master(m, tol, isos_per_direction))
            .collect::<Result<Vec<_>>>()?;
        self.objects = objects;
        Ok(&self.objects)
    }
}
extern "C" {
    fn narwhal_geometry_core_abi_version() -> u32;
    fn narwhal_geometry_core_capabilities() -> u64;
    fn hs_face_plane(bytes: *const u8, len: usize, index: u32, output: *mut f64) -> i32;
    fn hs_tess(bytes: *const u8, len: usize, tol: f64, isos: u32) -> *mut c_void;
    fn hs_free(p: *mut c_void);
    fn hs_data(p: *const c_void) -> *const f64;
    fn hs_size(p: *const c_void) -> usize;
    fn narwhal_geometry_core_recipe_replay_v1(
        input: *const u8,
        len: usize,
        flags: u32,
        output: *mut u8,
        capacity: usize,
        detail: *mut u8,
        detail_capacity: usize,
    ) -> i64;
}
struct Native(*mut c_void);
impl Drop for Native {
    fn drop(&mut self) {
        unsafe { hs_free(self.0) }
    }
}
struct Read<'a>(&'a [f64]);
impl Read<'_> {
    fn number(&mut self) -> Result<f64> {
        let (&v, rest) = self
            .0
            .split_first()
            .ok_or_else(|| Error("short native display data".into()))?;
        self.0 = rest;
        if !v.is_finite() {
            return Err(Error("nonfinite native data".into()));
        }
        Ok(v)
    }
    fn count(&mut self) -> Result<usize> {
        let v = self.number()?;
        if !(0.0..=10000000.0).contains(&v) || v.fract() != 0.0 {
            return Err(Error("invalid display count".into()));
        }
        Ok(v as usize)
    }
    fn points(&mut self, n: usize) -> Result<Vec<Point>> {
        (0..n)
            .map(|_| Ok([self.number()?, self.number()?, self.number()?]))
            .collect()
    }
    fn lines(&mut self, flagged: bool) -> Result<Vec<Polyline>> {
        let n = self.count()?;
        (0..n)
            .map(|_| {
                let topology_index = self.count()? as u32;
                let seam = flagged && self.count()? == 1;
                let n = self.count()?;
                Ok(Polyline {
                    topology_index,
                    seam,
                    points: self.points(n)?,
                })
            })
            .collect()
    }
}
fn tess_master(master: &Master, tol: f64, isos: u32) -> Result<Object> {
    let native = Native(unsafe { hs_tess(master.bytes.as_ptr(), master.bytes.len(), tol, isos) });
    if native.0.is_null() {
        return Err(Error(format!("{}: OCCT refused master/display", master.id)));
    }
    let len = unsafe { hs_size(native.0) };
    if len > 64000000 {
        return Err(Error("display exceeds transfer limit".into()));
    }
    let mut r = Read(unsafe { std::slice::from_raw_parts(hs_data(native.0), len) });
    let n = r.count()?;
    let mut faces = Vec::new();
    for _ in 0..n {
        let surface_type = r.count()? as u32;
        let nv = r.count()?;
        let nt = r.count()?;
        let vertices = r.points(nv)?;
        let mut triangles = Vec::new();
        for _ in 0..nt {
            let t = [r.count()? as u32, r.count()? as u32, r.count()? as u32];
            if t.iter().any(|&i| i as usize >= nv) {
                return Err(Error("invalid triangle".into()));
            }
            triangles.push(t);
        }
        faces.push(Face {
            surface_type,
            vertices,
            triangles,
        });
    }
    let edges = r.lines(true)?;
    let isos = r.lines(false)?;
    let nv = r.count()?;
    let vertices = r.points(nv)?;
    if !r.0.is_empty() {
        return Err(Error("trailing native data".into()));
    }
    Ok(Object {
        id: master.id.clone(),
        faces,
        edges,
        isos,
        vertices,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn scene(json: &str) -> Scene {
        Scene::load(vec![Master::from_recipe("part", json.as_bytes()).unwrap()]).unwrap()
    }
    fn draw(s: &mut Scene) {
        s.tess(
            View {
                min_world_units_per_pixel: 0.01,
            },
            1.0,
            2,
        )
        .unwrap();
    }
    #[test]
    fn cylinder_three_exact_faces_and_immutable_master() {
        let mut s = scene(r#"{"kind":"cylinder","radius":2,"height":4}"#);
        let before = s.masters()[0].bytes().to_vec();
        draw(&mut s);
        let o = &s.objects[0];
        assert_eq!(o.faces.len(), 3);
        assert_eq!(o.faces.iter().filter(|f| f.surface_type == 0).count(), 2);
        assert_eq!(o.faces.iter().filter(|f| f.surface_type == 1).count(), 1);
        assert!(!o.edges.is_empty() && !o.isos.is_empty());
        assert_eq!(s.masters()[0].bytes(), before);
    }
    fn hits_z(o: &Object, x: f64, y: f64) -> usize {
        o.faces
            .iter()
            .flat_map(|f| f.triangles.iter().map(move |t| (f, t)))
            .filter(|(f, t)| {
                let a = f.vertices[t[0] as usize];
                let b = f.vertices[t[1] as usize];
                let c = f.vertices[t[2] as usize];
                let cross = |a: Point, b: Point, p: Point| {
                    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
                };
                let area = cross(a, b, c);
                if area.abs() < 1e-12 {
                    return false;
                }
                let p = [x, y, 0.];
                let u = cross(a, b, p) / area;
                let v = cross(b, c, p) / area;
                let w = cross(c, a, p) / area;
                u >= 0. && v >= 0. && w >= 0.
            })
            .count()
    }
    #[test]
    fn drilled_box_seven_faces_and_hole_ray_misses() {
        let mut s = scene(
            r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":10,"dy":10,"dz":4},"b":{"kind":"cylinder","radius":2,"height":4,"xform":[1,0,0,5,0,1,0,5,0,0,1,0,0,0,0,1]}}"#,
        );
        draw(&mut s);
        let o = &s.objects[0];
        assert_eq!(o.faces.len(), 7);
        assert_eq!(o.faces.iter().filter(|f| f.surface_type == 0).count(), 6);
        assert_eq!(o.faces.iter().filter(|f| f.surface_type == 1).count(), 1);
        assert_eq!(hits_z(o, 5.13, 5.17), 0);
        assert!(hits_z(o, 1.13, 1.17) > 0);
        for iso in &o.isos {
            if o.faces[iso.topology_index as usize].surface_type == 0 {
                for p in iso
                    .points
                    .iter()
                    .copied()
                    .chain(iso.points.windows(2).map(|w| {
                        [
                            (w[0][0] + w[1][0]) * 0.5,
                            (w[0][1] + w[1][1]) * 0.5,
                            (w[0][2] + w[1][2]) * 0.5,
                        ]
                    }))
                {
                    if p[2].abs() < 1e-8 || (p[2] - 4.).abs() < 1e-8 {
                        assert!((p[0] - 5.).hypot(p[1] - 5.) >= 2. - 1e-6);
                    }
                }
            }
        }
    }
    #[test]
    fn refusal_and_transactional_display() {
        assert!(Master::from_recipe("bad", br#"{"kind":"not_implemented"}"#).is_err());
        assert!(Master::from_bytes("", b"x").is_err());
        let mut s = scene(r#"{"kind":"cylinder","radius":2,"height":4}"#);
        draw(&mut s);
        assert!(s
            .tess(
                View {
                    min_world_units_per_pixel: f64::NAN
                },
                1.,
                0
            )
            .is_err());
        assert_eq!(s.objects[0].faces.len(), 3);
        let bad = Master::from_bytes("bad", b"not a master").unwrap();
        let mut s = Scene::load(vec![bad]).unwrap();
        assert!(s
            .tess(
                View {
                    min_world_units_per_pixel: 1.
                },
                1.,
                0
            )
            .is_err());
    }
}

#[cfg(test)]
mod cplane_tests {
    use super::*;
    #[test]
    fn b5_exact_face_query_without_any_display_mesh() {
        let m = Master::from_recipe("cylinder", br#"{"kind":"cylinder","radius":2,"height":4}"#)
            .unwrap();
        let before = m.bytes().to_vec();
        let planes: Vec<_> = (0..3).map(|i| m.face_plane(i).unwrap()).collect();
        assert_eq!(planes.iter().filter(|p| p.is_some()).count(), 2);
        assert!(planes
            .iter()
            .flatten()
            .any(|p| p[0][2] == 4.0 && p[3][2] == 1.0));
        assert!(planes
            .iter()
            .flatten()
            .any(|p| p[0][2] == 0.0 && p[3][2] == -1.0));
        assert!(m.face_plane(3).is_err());
        assert!(Master::from_bytes("bad", b"invalid")
            .unwrap()
            .face_plane(0)
            .is_err());
        assert_eq!(m.bytes(), before);
    }
}
