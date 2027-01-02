// SPDX-License-Identifier: GPL-3.0-or-later
//! The document as the host sees it: each object's EXACT geometry, read by the pinned
//! openNURBS (`cpp/doc3dm.cpp`) and decoded here. Curves and surfaces stay NURBS; any
//! tessellation happens later in `tess` for display only and never replaces these.

use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct NurbsCurve {
    pub order: usize,
    pub knots: Vec<f64>,
    /// Homogeneous control points `[x*w, y*w, z*w, w]` as openNURBS stores them.
    pub cvs: Vec<f64>,
    pub rational: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NurbsSurface {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    /// Homogeneous CVs, index `(i * count[1] + j) * 4`.
    pub cvs: Vec<f64>,
    pub rational: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub surface: NurbsSurface,
    pub planar: bool,
    /// Outer trim loop as 3-D edge curves in loop order.
    pub outer_loop: Vec<NurbsCurve>,
    /// Inner trim loops (holes), each as 3-D edge curves in loop order.
    pub inner_loops: Vec<Vec<NurbsCurve>>,
    /// The trim loops in the surface's (u, v) parameter space (outer first, then
    /// holes), as 2-D curves with z = 0. Empty when the face is not trimmed.
    pub uv_loops: Vec<Vec<NurbsCurve>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Geometry {
    Curve(NurbsCurve),
    Brep {
        faces: Vec<Face>,
        edges: Vec<NurbsCurve>,
    },
    Mesh {
        vertices: Vec<[f64; 3]>,
        triangles: Vec<[u32; 3]>,
    },
    Point([f64; 3]),
    /// A point cloud (ON_PointCloud) as drawn: its points, exactly (its colours and
    /// normals stay in the document archive).
    Points(Vec<[f64; 3]>),
    /// An exact OCCT solid (recipe tree or master); display comes from `exact`.
    Solid(crate::exact::Source),
    /// A block instance as drawn: each definition member's geometry already carried by
    /// the instance placement, with the colour it draws in (host_document
    /// `instance_display`; nested instances flattened).
    Instance(Vec<(Geometry, [u8; 4])>),
    /// An annotation as drawn: its line work (leader polyline, dimension and extension
    /// lines) and its text at an anchor point (host_document display).
    Annotation {
        lines: Vec<Vec<[f64; 3]>>,
        text: Option<([f64; 3], String)>,
        /// The text drawn in its plane at its height (empty: drawn as a screen label).
        strokes: Vec<Vec<[f64; 3]>>,
        /// What is painted behind the strokes (TextMask).
        mask: Option<Box<TextMask>>,
    },
}

/// The rectangle painted behind an annotation's text: over what lies behind it and over
/// the annotation's own lines.
#[derive(Clone, Debug, PartialEq)]
pub struct TextMask {
    /// Counter-clockwise from the lower left, in the text's plane.
    pub corners: [[f64; 3]; 4],
    /// None: the background of the view.
    pub color: Option<[u8; 3]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub id: [u8; 16],
    pub color: [u8; 4],
    pub geometry: Geometry,
}

impl Object {
    /// The id as openNURBS prints a UUID (lower-case, 8-4-4-4-12).
    pub fn id_string(&self) -> String {
        let d = &self.id;
        let d1 = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
        let d2 = u16::from_le_bytes([d[4], d[5]]);
        let d3 = u16::from_le_bytes([d[6], d[7]]);
        let tail: String = d[8..].iter().map(|b| format!("{b:02x}")).collect();
        format!("{d1:08x}-{d2:04x}-{d3:04x}-{}-{}", &tail[..4], &tail[4..])
    }
}

/// A viewport id and a display mode id, as an object stores them.
pub type ViewMode = ([u8; 16], [u8; 16]);

/// A Patch/BlendSrf surface's rebuild inputs and options, recorded at
/// build time so a double-click can reopen it for editing (session
/// state, keyed by the created object's id string).
#[derive(Clone, Debug, PartialEq)]
pub struct PatchRecord {
    pub names: Vec<String>,
    pub edges: Vec<(String, u32)>,
    pub method: u8,
    pub continuity: u8,
    pub cont_a: Option<u8>,
    pub cont_b: Option<u8>,
    pub bulge_a: Option<f64>,
    pub bulge_b: Option<f64>,
    pub u: u32,
    pub v: u32,
    pub degree: Option<u8>,
    pub reverse_pairing: bool,
    pub blend_srf: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document {
    pub objects: Vec<Object>,
    /// Objects that are locked or on a locked layer: displayed, but neither picked nor
    /// snapped to (the reference application's SnapToLocked is off by default; narwhal3d SnapToLockedCmd).
    pub locked: std::collections::BTreeSet<[u8; 16]>,
    /// Picture objects (the Picture command): the image each shows on its rectangle.
    pub pictures: std::collections::BTreeMap<[u8; 16], std::sync::Arc<Picture>>,
    /// Patch/BlendSrf surfaces' rebuild inputs+options, by created object
    /// id string (double-click edit source; session state).
    pub patch_records: std::collections::BTreeMap<String, PatchRecord>,
    /// The exact master of each recipe shown when the whole display was last read from the
    /// document: checked to be what the recipe builds, and shared with the document. A
    /// display made from it needs no replay (#1266); a recipe not in here is replayed.
    pub masters: std::sync::Arc<std::collections::HashMap<String, std::sync::Arc<[u8]>>>,
    /// Objects whose render material colours their Rendered faces (its diffuse colour,
    /// with the display alpha), by id; any other object renders in its display colour.
    pub render_colors: std::collections::BTreeMap<[u8; 16], [u8; 4]>,
    /// Objects with a draw order other than the default 0 (BringToFront ...), by id.
    pub draw_order: std::collections::BTreeMap<[u8; 16], i32>,
    /// The enabled clipping planes shown ([`crate::special`]).
    pub clips: Vec<crate::special::Clip>,
    /// The clipping planes' section fills among `objects` ([`crate::special`]).
    pub sections: Vec<crate::special::SectionFill>,
    /// The lights shown that are on (Rendered uses them when there is any).
    pub lights: Vec<crate::special::SceneLight>,
    /// The opened file's viewport ids, in pane order (a clipping plane may name them).
    pub view_ids: Vec<[u8; 16]>,
    /// Objects with display modes of their own (SetObjectDisplayMode), by id: each a
    /// viewport id (zero: every viewport not named) and a display mode id.
    pub display_modes: std::collections::BTreeMap<[u8; 16], Vec<ViewMode>>,
}

impl Document {
    pub fn draw_order_of(&self, id: &[u8; 16]) -> i32 {
        self.draw_order.get(id).copied().unwrap_or(0)
    }

    /// Per object, how far up the draw order it is (the lowest value in use is 0; the
    /// default 0 counts as in use). Empty when no object has a draw order: the view then
    /// draws exactly as it did without one.
    pub fn draw_ranks(&self) -> Vec<u32> {
        if self.draw_order.is_empty() {
            return Vec::new();
        }
        let mut values: Vec<i32> = self.draw_order.values().copied().chain([0]).collect();
        values.sort_unstable();
        values.dedup();
        self.objects
            .iter()
            .map(|o| {
                values
                    .binary_search(&self.draw_order_of(&o.id))
                    .unwrap_or(0) as u32
            })
            .collect()
    }
}

/// A Picture's image as drawn: RGBA8 rows (top row first) on the rectangle whose
/// corners are the surface at (s, t) = (0,0), (1,0), (1,1), (0,1); the image's top
/// edge is t = 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub corners: [[f64; 3]; 4],
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decodes a picture image (PNG or JPEG) to RGBA8 (width, height, rows, top first).
/// Other formats are refused by name.
pub fn decode_image(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        decode_jpeg(bytes)
    } else if bytes.starts_with(b"\x89PNG") {
        decode_png(bytes)
    } else {
        Err("not a PNG or JPEG image; only PNG and JPEG pictures are implemented".into())
    }
}

/// Decodes a JPEG (zune-jpeg, pure Rust) to RGBA8.
pub fn decode_jpeg(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(
        zune_core::bytestream::ZCursor::new(bytes),
        options,
    );
    let px = d
        .decode()
        .map_err(|e| format!("the JPEG could not be decoded: {e:?}"))?;
    let (w, h) = d.dimensions().ok_or("the JPEG has no size")?;
    if px.len() != w * h * 4 {
        return Err("the JPEG decoded to an unexpected size".into());
    }
    Ok((w as u32, h as u32, px))
}

/// Decodes a PNG to RGBA8 (width, height, rows).
pub fn decode_png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut d = png::Decoder::new(std::io::Cursor::new(bytes));
    d.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = d
        .read_info()
        .map_err(|e| format!("not a PNG image the host can read ({e})"))?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("the PNG is too large")?];
    let info = r
        .next_frame(&mut buf)
        .map_err(|e| format!("the PNG could not be decoded: {e}"))?;
    let (w, h) = (info.width, info.height);
    let px = (w * h) as usize;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..px * 4].to_vec(),
        png::ColorType::Rgb => buf[..px * 3]
            .chunks_exact(3)
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf[..px * 2]
            .chunks_exact(2)
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        png::ColorType::Grayscale => buf[..px].iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err("an indexed PNG was not expanded".into()),
    };
    Ok((w, h, rgba))
}

/// Encodes RGBA8 rows (top first) as PNG.
pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut e = png::Encoder::new(&mut out, width, height);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let mut w = e.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

#[cfg(has_opennurbs)]
mod ffi {
    extern "C" {
        pub fn nh3dm_read(path: *const std::ffi::c_char, size: *mut usize) -> *mut u8;
        pub fn nh3dm_free(buffer: *mut u8);
        pub fn nh3dm_write_fixture(path: *const std::ffi::c_char) -> i32;
    }
}

#[cfg(has_opennurbs)]
fn c_path(path: &Path) -> Result<std::ffi::CString, String> {
    std::ffi::CString::new(path.to_string_lossy().as_bytes()).map_err(|e| e.to_string())
}

/// Reads a `.3dm` through the pinned openNURBS.
pub fn open(path: &Path) -> Result<Document, String> {
    #[cfg(has_opennurbs)]
    {
        let c = c_path(path)?;
        let mut size = 0usize;
        // openNURBS is not thread-safe: every call holds host_document's one lock.
        let bytes = narwhal_host_document::with_opennurbs(|| {
            // SAFETY: valid NUL-terminated path and out pointer; the buffer is freed below.
            let buffer = unsafe { ffi::nh3dm_read(c.as_ptr(), &mut size) };
            if buffer.is_null() {
                return None;
            }
            // SAFETY: the reader returned `size` initialised bytes.
            let bytes = unsafe { std::slice::from_raw_parts(buffer, size) }.to_vec();
            unsafe { ffi::nh3dm_free(buffer) };
            Some(bytes)
        })
        .ok_or_else(|| format!("openNURBS could not read {}", path.display()))?;
        decode(&bytes)
    }
    #[cfg(not(has_opennurbs))]
    {
        Err(format!(
            "not implemented in this build: the openNURBS reader was not built, cannot open {}",
            path.display()
        ))
    }
}

/// Writes the test fixture (box, cylinder, sphere, NURBS curve) with openNURBS.
pub fn write_fixture(path: &Path) -> Result<(), String> {
    #[cfg(has_opennurbs)]
    {
        let c = c_path(path)?;
        // SAFETY: valid NUL-terminated path.
        let rc = narwhal_host_document::with_opennurbs(|| unsafe {
            ffi::nh3dm_write_fixture(c.as_ptr())
        });
        if rc == 0 {
            return Ok(());
        }
        Err("openNURBS could not write the fixture".into())
    }
    #[cfg(not(has_opennurbs))]
    {
        Err(format!(
            "not implemented in this build: no openNURBS, cannot write {}",
            path.display()
        ))
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.b.len());
        let end = end.ok_or("truncated document stream")?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn count(&mut self, limit: usize) -> Result<usize, String> {
        let n = self.u32()? as usize;
        if n > limit {
            return Err(format!("count {n} exceeds {limit}"));
        }
        Ok(n)
    }
    fn f64(&mut self) -> Result<f64, String> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f64s(&mut self, n: usize) -> Result<Vec<f64>, String> {
        (0..n).map(|_| self.f64()).collect()
    }
    fn curve(&mut self) -> Result<NurbsCurve, String> {
        let order = self.count(64)?;
        let count = self.count(1 << 22)?;
        let rational = self.u8()? != 0;
        if order < 2 || count < order {
            return Err("bad curve".into());
        }
        let knots = self.f64s(order + count - 2)?;
        let cvs = self.f64s(count * 4)?;
        Ok(NurbsCurve {
            order,
            knots,
            cvs,
            rational,
        })
    }
    fn surface(&mut self) -> Result<NurbsSurface, String> {
        let order = [self.count(64)?, self.count(64)?];
        let count = [self.count(1 << 16)?, self.count(1 << 16)?];
        let rational = self.u8()? != 0;
        if order.iter().zip(&count).any(|(&o, &c)| o < 2 || c < o) {
            return Err("bad surface".into());
        }
        let knots = [
            self.f64s(order[0] + count[0] - 2)?,
            self.f64s(order[1] + count[1] - 2)?,
        ];
        let cvs = self.f64s(count[0] * count[1] * 4)?;
        Ok(NurbsSurface {
            order,
            count,
            knots,
            cvs,
            rational,
        })
    }
}

/// Decodes the reader's stream (`NH3D0002`).
pub fn decode(bytes: &[u8]) -> Result<Document, String> {
    let mut r = Reader { b: bytes, at: 0 };
    if r.take(8)? != b"NH3D0002" {
        return Err("not a document stream".into());
    }
    let n = r.count(1 << 24)?;
    let mut objects = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let id: [u8; 16] = r.take(16)?.try_into().unwrap();
        let kind = r.u32()?;
        let color: [u8; 4] = r.take(4)?.try_into().unwrap();
        let size = r.u32()? as usize;
        let start = r.at;
        let geometry = match kind {
            1 => Geometry::Curve(r.curve()?),
            2 => {
                let nf = r.count(1 << 20)?;
                let mut faces = Vec::with_capacity(nf.min(4096));
                for _ in 0..nf {
                    let surface = r.surface()?;
                    let planar = r.u8()? != 0;
                    // Loops: outer first, then holes; each = 3-D edges, then (u, v) trims.
                    let nl = r.count(1 << 20)?;
                    let mut edges3 = Vec::with_capacity(nl.min(64));
                    let mut uv_loops = Vec::with_capacity(nl.min(64));
                    for _ in 0..nl {
                        let n = r.count(1 << 20)?;
                        edges3.push((0..n).map(|_| r.curve()).collect::<Result<Vec<_>, _>>()?);
                        let n = r.count(1 << 20)?;
                        uv_loops.push((0..n).map(|_| r.curve()).collect::<Result<Vec<_>, _>>()?);
                    }
                    let mut loops = edges3.into_iter();
                    faces.push(Face {
                        surface,
                        planar,
                        outer_loop: loops.next().unwrap_or_default(),
                        inner_loops: loops.collect(),
                        uv_loops,
                    });
                }
                let ne = r.count(1 << 22)?;
                let edges = (0..ne).map(|_| r.curve()).collect::<Result<_, _>>()?;
                Geometry::Brep { faces, edges }
            }
            3 => {
                let nv = r.count(1 << 26)?;
                let vertices = (0..nv)
                    .map(|_| Ok([r.f64()?, r.f64()?, r.f64()?]))
                    .collect::<Result<Vec<_>, String>>()?;
                let nt = r.count(1 << 27)?;
                let triangles = (0..nt)
                    .map(|_| Ok([r.u32()?, r.u32()?, r.u32()?]))
                    .collect::<Result<Vec<_>, String>>()?;
                if triangles.iter().flatten().any(|&i| i as usize >= nv) {
                    return Err("mesh index out of range".into());
                }
                Geometry::Mesh {
                    vertices,
                    triangles,
                }
            }
            4 => Geometry::Point([r.f64()?, r.f64()?, r.f64()?]),
            _ => return Err(format!("unknown object kind {kind}")),
        };
        if r.at - start != size {
            return Err("object size mismatch".into());
        }
        objects.push(Object {
            id,
            color,
            geometry,
        });
    }
    if r.at != bytes.len() {
        return Err("trailing bytes in document stream".into());
    }
    Ok(Document {
        objects,
        ..Default::default()
    })
}
