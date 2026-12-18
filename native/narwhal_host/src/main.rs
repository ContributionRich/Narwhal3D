// SPDX-License-Identifier: GPL-3.0-or-later
//! `narwhal-host [FILE.3dm] [--headless --out FRAME.png] [--size WxH] [--mode shaded|wireframe]
//!               [--pick X,Y]... [--frames N] [--write-fixture PATH]`

use narwhal_host::render::{depth_view, Gpu, Mode, Offscreen, Renderer};
use narwhal_host::{document, Scene};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

struct Args {
    file: Option<PathBuf>,
    headless: bool,
    out: Option<PathBuf>,
    size: (u32, u32),
    mode: Mode,
    picks: Vec<(f64, f64)>,
    frames: u32,
    fixture: Option<PathBuf>,
}

fn parse() -> Result<Args, String> {
    let mut a = Args {
        file: None,
        headless: false,
        out: None,
        size: (1280, 800),
        mode: Mode::Shaded,
        picks: Vec::new(),
        frames: 0,
        fixture: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--headless" => a.headless = true,
            "--out" => a.out = Some(value()?.into()),
            "--size" => {
                let v = value()?;
                let (w, h) = v.split_once('x').ok_or("--size WxH")?;
                a.size = (
                    w.parse().map_err(|_| "bad width")?,
                    h.parse().map_err(|_| "bad height")?,
                );
            }
            "--mode" => {
                a.mode = match value()?.as_str() {
                    "shaded" => Mode::Shaded,
                    "wireframe" => Mode::Wireframe,
                    m => return Err(format!("unknown mode {m}")),
                }
            }
            "--pick" => {
                let v = value()?;
                let (x, y) = v.split_once(',').ok_or("--pick X,Y")?;
                a.picks.push((
                    x.parse().map_err(|_| "bad x")?,
                    y.parse().map_err(|_| "bad y")?,
                ));
            }
            "--frames" => a.frames = value()?.parse().map_err(|_| "bad --frames")?,
            "--write-fixture" => a.fixture = Some(value()?.into()),
            f if !f.starts_with("--") && a.file.is_none() => a.file = Some(f.into()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(a)
}

fn load(args: &Args) -> Result<Scene, String> {
    let t = Instant::now();
    let doc = match &args.file {
        Some(f) => document::open(f)?,
        None => document::Document::default(),
    };
    let read_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let scene = Scene::new(doc, args.size.0 as f64, args.size.1 as f64);
    println!(
        "loaded objects={} triangles={} wires={} read_ms={read_ms:.1} display_ms={:.1}",
        scene.doc.objects.len(),
        scene.shaded.triangles.len(),
        scene.wires.owner.len(),
        t.elapsed().as_secs_f64() * 1e3
    );
    Ok(scene)
}

fn report_picks(scene: &mut Scene, args: &Args) {
    for &(x, y) in &args.picks {
        let hit = if args.mode == Mode::Wireframe {
            let empty = Default::default();
            narwhal_host::pick::pick(&scene.camera, &empty, &scene.wires, x, y)
        } else {
            scene.pick(x, y)
        };
        match hit {
            Some(p) => {
                let id = scene.doc.objects[p.object as usize].id_string();
                println!(
                    "pick {x},{y} -> {id} via {}",
                    if p.by_wire { "wire" } else { "face" }
                );
            }
            None => println!("pick {x},{y} -> none"),
        }
    }
}

fn headless(args: Args, started: Instant) -> Result<(), String> {
    let mut scene = load(&args)?;
    let gpu = Gpu::new(None, Gpu::instance())?;
    println!(
        "adapter {} ({:?})",
        gpu.adapter_info.name, gpu.adapter_info.backend
    );
    let mut renderer = Renderer::new(&gpu, narwhal_host::render::FORMAT);
    renderer.mode = args.mode;
    scene.upload(&gpu, &mut renderer);
    let target = Offscreen::new(&gpu, args.size.0, args.size.1);
    renderer.draw(&gpu, &scene.camera, &target.color_view, &target.depth_view);
    let mut overlay = narwhal_host::ui::Overlay::new(&gpu, narwhal_host::render::FORMAT)?;
    overlay.paint(&gpu, &target.color_view, args.size.0, args.size.1)?;
    let pixels = target.read(&gpu);
    println!(
        "first_frame_ms={:.1}",
        started.elapsed().as_secs_f64() * 1e3
    );
    if args.frames > 0 {
        let t = Instant::now();
        for _ in 0..args.frames {
            scene.camera.orbit(2.0, 0.0);
            renderer.draw(&gpu, &scene.camera, &target.color_view, &target.depth_view);
            let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        }
        println!(
            "frame_ms={:.3} over {} frames",
            t.elapsed().as_secs_f64() * 1e3 / args.frames as f64,
            args.frames
        );
    }
    report_picks(&mut scene, &args);
    if let Some(out) = &args.out {
        let image = narwhal_document_core::png::Rgba::new(args.size.0, args.size.1, pixels)?;
        std::fs::write(out, narwhal_document_core::png::encode(&image))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

mod window {
    use super::*;
    use narwhal_host::camera::{rmb_action, scroll_action, Nav, MOD_ALT, MOD_CTRL, MOD_SHIFT};
    use winit::application::ApplicationHandler;
    use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    use winit::keyboard::{Key, ModifiersState, NamedKey};
    use winit::window::{Window, WindowId};

    struct Live {
        window: Arc<Window>,
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        gpu: Gpu,
        renderer: Renderer,
        overlay: narwhal_host::ui::Overlay,
        depth: wgpu::TextureView,
    }

    pub struct App {
        scene: Scene,
        mode: Mode,
        live: Option<Live>,
        mods: ModifiersState,
        cursor: (f64, f64),
        rmb: Option<(f64, f64)>,
        error: Option<String>,
    }

    impl App {
        pub fn new(scene: Scene, mode: Mode) -> Self {
            Self {
                scene,
                mode,
                live: None,
                mods: ModifiersState::empty(),
                cursor: (0.0, 0.0),
                rmb: None,
                error: None,
            }
        }

        fn mods(&self) -> u32 {
            (if self.mods.control_key() { MOD_CTRL } else { 0 })
                | (if self.mods.shift_key() { MOD_SHIFT } else { 0 })
                | (if self.mods.alt_key() { MOD_ALT } else { 0 })
        }

        fn redraw(&mut self) {
            if let Some(live) = &mut self.live {
                if self.scene.refresh_wires() {
                    self.scene.upload(&live.gpu, &mut live.renderer);
                }
                let frame = match live.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(f)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
                    _ => {
                        live.surface.configure(&live.gpu.device, &live.config);
                        return;
                    }
                };
                let view = frame.texture.create_view(&Default::default());
                live.renderer
                    .draw(&live.gpu, &self.scene.camera, &view, &live.depth);
                let (w, h) = (live.config.width, live.config.height);
                if let Err(e) = live.overlay.paint(&live.gpu, &view, w, h) {
                    self.error.get_or_insert(e);
                }
                live.gpu.queue.present(frame);
            }
        }
    }

    impl ApplicationHandler for App {
        fn resumed(&mut self, el: &ActiveEventLoop) {
            if self.live.is_some() {
                return;
            }
            let attrs =
                Window::default_attributes().with_title("Narwhal 3D (native host prototype)");
            let window = match el.create_window(attrs) {
                Ok(w) => Arc::new(w),
                Err(e) => {
                    self.error = Some(e.to_string());
                    el.exit();
                    return;
                }
            };
            let instance = Gpu::instance();
            let surface = match instance.create_surface(window.clone()) {
                Ok(s) => s,
                Err(e) => {
                    self.error = Some(e.to_string());
                    el.exit();
                    return;
                }
            };
            let gpu = match Gpu::new(Some(&surface), instance) {
                Ok(g) => g,
                Err(e) => {
                    self.error = Some(e);
                    el.exit();
                    return;
                }
            };
            let size = window.inner_size();
            let caps = surface.get_capabilities(gpu.adapter());
            let format = caps
                .formats
                .iter()
                .copied()
                .find(|f| !f.is_srgb())
                .unwrap_or(caps.formats[0]);
            let config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format,
                width: size.width.max(1),
                height: size.height.max(1),
                present_mode: wgpu::PresentMode::AutoVsync,
                desired_maximum_frame_latency: 2,
                alpha_mode: caps.alpha_modes[0],
                view_formats: vec![],
                color_space: wgpu::SurfaceColorSpace::Auto,
            };
            surface.configure(&gpu.device, &config);
            let mut renderer = Renderer::new(&gpu, format);
            renderer.mode = self.mode;
            self.scene.camera.width = config.width as f64;
            self.scene.camera.height = config.height as f64;
            self.scene.upload(&gpu, &mut renderer);
            let depth = depth_view(&gpu, config.width, config.height);
            let overlay = match narwhal_host::ui::Overlay::new(&gpu, format) {
                Ok(o) => o,
                Err(e) => {
                    self.error = Some(e);
                    el.exit();
                    return;
                }
            };
            self.live = Some(Live {
                window,
                surface,
                config,
                gpu,
                renderer,
                overlay,
                depth,
            });
        }

        fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
            match event {
                WindowEvent::CloseRequested => el.exit(),
                WindowEvent::Resized(size) => {
                    if let Some(live) = &mut self.live {
                        live.config.width = size.width.max(1);
                        live.config.height = size.height.max(1);
                        live.surface.configure(&live.gpu.device, &live.config);
                        live.depth = depth_view(&live.gpu, live.config.width, live.config.height);
                        self.scene.camera.width = live.config.width as f64;
                        self.scene.camera.height = live.config.height as f64;
                        live.window.request_redraw();
                    }
                }
                WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
                WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                    if let Some(live) = &mut self.live {
                        let mode = match event.logical_key {
                            Key::Character(ref c) if c == "w" => Some(Mode::Wireframe),
                            Key::Character(ref c) if c == "s" => Some(Mode::Shaded),
                            Key::Named(NamedKey::Escape) => {
                                self.scene.selected = None;
                                Some(live.renderer.mode)
                            }
                            _ => None,
                        };
                        if let Some(mode) = mode {
                            live.renderer.mode = mode;
                            self.mode = mode;
                            self.scene.upload(&live.gpu, &mut live.renderer);
                            live.window.request_redraw();
                        }
                    }
                }
                WindowEvent::CursorMoved { position, .. } => {
                    let (dx, dy) = (position.x - self.cursor.0, position.y - self.cursor.1);
                    self.cursor = (position.x, position.y);
                    if self.rmb.is_some() {
                        match rmb_action(self.mods()) {
                            Nav::Rotate => self.scene.camera.orbit(dx, dy),
                            Nav::Pan => self.scene.camera.pan(dx, dy),
                            Nav::Zoom | Nav::Dolly => self.scene.camera.zoom(-dy / 40.0),
                            Nav::Other => {}
                        }
                        if let Some(live) = &self.live {
                            live.window.request_redraw();
                        }
                    }
                }
                WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                    (MouseButton::Right, ElementState::Pressed) => self.rmb = Some(self.cursor),
                    (MouseButton::Right, ElementState::Released) => self.rmb = None,
                    (MouseButton::Left, ElementState::Pressed) => {
                        let (x, y) = self.cursor;
                        let hit = if self.mode == Mode::Wireframe {
                            let empty = Default::default();
                            narwhal_host::pick::pick(
                                &self.scene.camera,
                                &empty,
                                &self.scene.wires,
                                x,
                                y,
                            )
                        } else {
                            self.scene.pick(x, y)
                        };
                        self.scene.selected = hit.map(|p| p.object);
                        if let Some(live) = &mut self.live {
                            self.scene.upload(&live.gpu, &mut live.renderer);
                            live.window.request_redraw();
                        }
                    }
                    _ => {}
                },
                WindowEvent::MouseWheel { delta, .. } => {
                    let notches = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y as f64,
                        MouseScrollDelta::PixelDelta(p) => p.y / 40.0,
                    };
                    if matches!(scroll_action(self.mods()), Nav::Zoom | Nav::Dolly) {
                        self.scene.camera.zoom(notches);
                    }
                    if let Some(live) = &self.live {
                        live.window.request_redraw();
                    }
                }
                WindowEvent::RedrawRequested => self.redraw(),
                _ => {}
            }
        }
    }

    pub fn run(scene: Scene, mode: Mode) -> Result<(), String> {
        let el = EventLoop::new().map_err(|e| e.to_string())?;
        let mut app = App::new(scene, mode);
        el.run_app(&mut app).map_err(|e| e.to_string())?;
        app.error.map_or(Ok(()), Err)
    }
}

fn main() {
    let started = Instant::now();
    let result = parse().and_then(|args| {
        if let Some(path) = &args.fixture {
            return document::write_fixture(path);
        }
        if args.headless {
            headless(args, started)
        } else {
            let mode = args.mode;
            window::run(load(&args)?, mode)
        }
    });
    if let Err(e) = result {
        eprintln!("narwhal-host: {e}");
        std::process::exit(1);
    }
}
