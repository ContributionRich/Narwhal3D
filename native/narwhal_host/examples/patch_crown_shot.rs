//! Screenshot driver for the Patch command on a crown surface.
//!
//! Seeds a domed crown face with a four-edge loop lying on it, starts Patch
//! (the toolbox popup opens over the live preview), sets Edge 1 continuity
//! to G1 in the toolbox, and renders headless frames to PNG:
//! `popup.png` (toolbox open), `preview.png` (G1 set, preview live) and
//! `crown.png` (the solved patch surface in the document).
//!
//! Run: cargo run --manifest-path native/narwhal_host/Cargo.toml \
//!   --example patch_crown_shot -- <out-dir>

use narwhal_host::app::App;
use narwhal_host::document::{Document, Face, Geometry, NurbsCurve, NurbsSurface, Object};
use narwhal_host::render::{Gpu, Mode, Offscreen, Renderer};
use narwhal_host::ui::{Overlay, PatchControl};
use narwhal_host::Scene;

const W: u32 = 1600;
const H: u32 = 1000;

fn seed(doc: &mut Document, geometry: Geometry) -> String {
    let n = doc.objects.len();
    let mut id = [0u8; 16];
    id[0] = 0xA0;
    id[1] = (n + 1) as u8;
    id[15] = 0x5A;
    doc.objects.push(Object {
        id,
        color: [210, 180, 60, 255],
        geometry,
    });
    doc.objects.last().expect("seeded").id_string()
}

fn crown_doc() -> (Document, Vec<String>) {
    let f = |x: f64, y: f64| 10.0 - (x * x + y * y) / 8.0;
    let pos = [-5.0, -2.5, 0.0, 2.5, 5.0];
    let mut cvs = Vec::new();
    // i along U = x, j along V = y, so the face normal points up (+z).
    for &x in &pos {
        for &y in &pos {
            cvs.extend([x, y, f(x, y), 1.0]);
        }
    }
    let mut doc = Document::default();
    // Outer boundary of the crown surface (its control rows/columns).
    let ctrl = |i: usize, j: usize| -> [f64; 4] {
        let h = &cvs[(i * 5 + j) * 4..(i * 5 + j) * 4 + 4];
        [h[0], h[1], h[2], h[3]]
    };
    let edge = |pts: Vec<[f64; 4]>| NurbsCurve {
        order: 4,
        knots: vec![0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0],
        cvs: pts.iter().flat_map(|p| p.iter().copied()).collect(),
        rational: false,
    };
    let row = |fixed: usize, along_i: bool| -> Vec<[f64; 4]> {
        (0..5)
            .map(|k| {
                if along_i {
                    ctrl(k, fixed)
                } else {
                    ctrl(fixed, k)
                }
            })
            .collect()
    };
    let outer = vec![
        edge(row(0, true)),
        edge(row(4, false)),
        edge(row(4, true).into_iter().rev().collect()),
        edge(row(0, false).into_iter().rev().collect()),
    ];
    // UV trim loop: the full [0,1]^2 rectangle (2D curves, z = 0).
    let uv_edge = |a: [f64; 2], b: [f64; 2]| NurbsCurve {
        order: 2,
        knots: vec![0.0, 1.0],
        cvs: vec![a[0], a[1], 0.0, 1.0, b[0], b[1], 0.0, 1.0],
        rational: false,
    };
    let uv_loop = vec![
        uv_edge([0.0, 0.0], [1.0, 0.0]),
        uv_edge([1.0, 0.0], [1.0, 1.0]),
        uv_edge([1.0, 1.0], [0.0, 1.0]),
        uv_edge([0.0, 1.0], [0.0, 0.0]),
    ];
    let crown = seed(
        &mut doc,
        Geometry::Brep {
            faces: vec![Face {
                surface: NurbsSurface {
                    order: [4, 4],
                    count: [5, 5],
                    knots: [
                        vec![0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0],
                        vec![0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0],
                    ],
                    cvs,
                    rational: false,
                },
                planar: false,
                outer_loop: outer.clone(),
                inner_loops: Vec::new(),
                uv_loops: vec![uv_loop],
            }],
            edges: outer,
        },
    );
    // Loop edges: quadratic Beziers on the dome at u,v in [0.32, 0.68]^2,
    // evaluated through the same conversion the command uses.
    let crown_surface = match &doc.objects[0].geometry {
        Geometry::Brep { faces, .. } => {
            narwhal_host::app::patch_photo_surface(&faces[0].surface).expect("crown converts")
        }
        _ => panic!("crown face"),
    };
    let at = |u: f64, v: f64| {
        let p = crown_surface.eval(u, v);
        [p.x, p.y, p.z]
    };
    let (lo, hi, mid) = (0.32, 0.68, 0.5);
    let corners = [at(lo, lo), at(hi, lo), at(hi, hi), at(lo, hi)];
    let mids = [at(mid, lo), at(hi, mid), at(mid, hi), at(lo, mid)];
    let mut names = vec![crown];
    for i in 0..4 {
        let (p0, p1, m) = (corners[i], corners[(i + 1) % 4], mids[i]);
        let c = [
            2.0 * m[0] - (p0[0] + p1[0]) / 2.0,
            2.0 * m[1] - (p0[1] + p1[1]) / 2.0,
            2.0 * m[2] - (p0[2] + p1[2]) / 2.0,
        ];
        names.push(seed(
            &mut doc,
            Geometry::Curve(NurbsCurve {
                order: 3,
                knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                cvs: vec![
                    p0[0], p0[1], p0[2], 1.0, c[0], c[1], c[2], 1.0, p1[0], p1[1], p1[2], 1.0,
                ],
                rational: false,
            }),
        ));
    }
    (doc, names)
}

fn host_surface(s: &patch_core::nurbs::NurbsSurface) -> NurbsSurface {
    let (nu, nv) = (s.nu(), s.nv());
    let mut cvs = Vec::with_capacity(nu * nv * 4);
    let mut rational = false;
    for i in 0..nu {
        for j in 0..nv {
            let w = s.weight(i, j);
            if (w - 1.0).abs() > 1e-12 {
                rational = true;
            }
            let p = s.control[i][j];
            cvs.extend([p.x * w, p.y * w, p.z * w, w]);
        }
    }
    NurbsSurface {
        order: [s.degree_u + 1, s.degree_v + 1],
        count: [nu, nv],
        knots: [
            s.knots_u[1..s.knots_u.len() - 1].to_vec(),
            s.knots_v[1..s.knots_v.len() - 1].to_vec(),
        ],
        cvs,
        rational,
    }
}

struct Shot {
    gpu: Gpu,
    target: Offscreen,
    overlay: Overlay,
    renderer: Renderer,
}

impl Shot {
    fn new() -> Result<Self, String> {
        let gpu = Gpu::new(None, Gpu::instance())?;
        let target = Offscreen::new(&gpu, W, H);
        let overlay = Overlay::new(&gpu, narwhal_host::render::UI_FORMAT)?;
        let renderer = Renderer::new(&gpu, narwhal_host::render::viewport_format(&gpu));
        Ok(Self {
            gpu,
            target,
            overlay,
            renderer,
        })
    }

    fn register_icons(&mut self, hud: &mut narwhal_host::ui::HostUi) {
        self.overlay.register_icons(&self.gpu, hud);
    }

    fn frame(&mut self, app: &mut App, path: &str) -> Result<(), String> {
        self.overlay.list(&mut app.hud, W, H)?;
        app.scene.upload(&self.gpu, &mut self.renderer);
        app.scene.draw(
            &self.gpu,
            &self.renderer,
            &self.target.color_view,
            &self.target.depth_view,
        );
        self.overlay
            .paint(&self.gpu, &mut app.hud, &self.target.ui_view, W, H)?;
        let pixels = self.target.read(&self.gpu);
        let image = narwhal_document_core::png::Rgba::new(W, H, pixels)?;
        std::fs::write(path, narwhal_document_core::png::encode(&image))
            .map_err(|e| e.to_string())?;
        println!("wrote {path}");
        Ok(())
    }
}

fn main() -> Result<(), String> {
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/tmp/patch-shot".into());
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let (doc, names) = crown_doc();
    let scene = Scene::new(doc, f64::from(W), f64::from(H));
    let mut app = App::new(scene, Mode::Shaded, H);
    app.enable_chrome()?;
    app.resize(W, H);
    app.hud.follow_interface_scale = true;
    app.scene.active = 1;
    for v in &mut app.scene.views {
        v.camera.zoom_extents([-7.0, -7.0, -2.0], [7.0, 7.0, 12.0]);
    }
    app.scene.selected = (0..5).collect();
    app.sync();

    let mut shot = Shot::new()?;
    shot.register_icons(&mut app.hud);
    app.type_text("Patch\n");
    app.sync();
    if app.hud.patch_popup.is_none() {
        return Err(format!(
            "Patch toolbox did not open; prompt={:?} last={:?}",
            app.prompt(),
            app.hud.cmd.transcript().last()
        ));
    }
    shot.frame(&mut app, &format!("{out}/popup.png"))?;

    // Click Edge 1 -> G1 in the toolbox.
    let (cx, cy) = {
        let v = app.hud.bands(W, H).viewport;
        let (_, hits, _) = app.hud.patch_popup.as_ref().expect("open").layout(v);
        let hit = hits
            .iter()
            .find(|h| {
                h.control
                    == PatchControl::Continuity {
                        edge: Some(0),
                        value: 1,
                    }
            })
            .expect("Edge1 G1 button");
        (
            hit.rect[0] + hit.rect[2] / 2.0,
            hit.rect[1] + hit.rect[3] / 2.0,
        )
    };
    app.click(cx, cy);
    app.sync();
    shot.frame(&mut app, &format!("{out}/preview.png"))?;

    // Solve with the toolbox settings and place the result in the document
    // (the in-app commit needs the native document build; the geometry path
    // is the command's own).
    let st = {
        let protocol = app.runner.session_protocol().expect("Patch running");
        narwhal_command_core::surface_cmds::patch_settings(protocol)
            .map_err(|e| format!("settings: {e}"))?
    };
    let built = App::patch_built(&app.scene.doc, &names, &st)?;
    let result = patch_core::solver::solve(&built.spec).map_err(|e| e.to_string())?;
    println!(
        "solved: max_deviation={:.3e} pass={} edges={}",
        result.metrics.max_deviation,
        result.metrics.pass,
        result.edges.len()
    );
    for e in &result.edges {
        println!(
            "  edge {}: G0 {:.2e} G1 {:.3}deg pass_g1={}",
            e.edge, e.g0_max, e.g1_max_deg, e.pass_g1
        );
    }
    let geom = Geometry::Brep {
        faces: vec![Face {
            surface: host_surface(&result.surface),
            planar: false,
            outer_loop: built.boundary_docs.clone(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }],
        edges: built.boundary_docs.clone(),
    };
    seed(&mut app.scene.doc, geom);
    app.hud.patch_popup = None;
    app.scene.selected = vec![5];
    app.sync();
    shot.frame(&mut app, &format!("{out}/crown.png"))?;
    Ok(())
}
