// SPDX-License-Identifier: GPL-3.0-or-later
//! `narwhal-host [FILE.3dm] [--headless --out FRAME.png] [--size WxH] [--mode shaded|wireframe|rendered|ghosted|x-ray|technical|pen|artistic]
//!               [--pick X,Y]... [--frames N] [--write-fixture PATH]
//!               [--type TEXT] [--cursor X,Y] [--click X,Y]... [--exit-after-frames N]
//!               [--recipe FILE.json]... [--master FILE.brep]... [--maximize] [--bare]
//!               [--orbit-frames N]`
//!
//! `--orbit-frames N` profiles a view orbit in the window (#1599): each presented frame
//! turns the active view as a right-button drag of [`ORBIT_STEP_PX`] would, N times, then
//! prints the time between presented frames (`orbit frames=N median=... p95=... max=...`)
//! and closes. Run it with `NW_FRAME_LOG=1` for the per-frame breakdown.
//!
//! `--bare` leaves out the application chrome (menus, toolbars, side panels and the
//! viewports' axis gizmos) and keeps only the command line and status bar below the
//! viewports.
//!
//! `--maximize` starts with the active (Perspective) viewport maximized instead of the
//! four-view layout.
//!
//! `--recipe`/`--master` add exact OCCT solids (a geometry_core recipe tree, or a BinTools
//! master) to the document; they display only in a build with the `exact` feature. The
//! .3dm reader does not resolve the app's saved masters/recipes yet.
//!
//! Scripted input, applied in argument order before the headless frame (or the first
//! window frame): `--type` types into the command line (`\n` Enter, `\t` Tab, `\e`
//! Esc), `--cursor` moves the cursor, `--click` left-clicks (viewport, prompt options,
//! completion rows, status panes). `--exit-after-frames N` closes the window after N
//! presented frames (window smoke checks on a private display). The 3D viewport is
//! the frame minus the UI band.

use narwhal_host::app::App;
use narwhal_host::render::{depth_view, Gpu, Mode, Offscreen, Renderer};
use narwhal_host::ui;
use narwhal_host::{document, Scene};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

struct Args {
    file: Option<PathBuf>,
    headless: bool,
    out: Option<PathBuf>,
    size: (u32, u32),
    /// `--size` was given: the window opens at that size instead of maximized.
    size_given: bool,
    mode: Mode,
    picks: Vec<(f64, f64)>,
    frames: u32,
    fixture: Option<PathBuf>,
    events: Vec<Ev>,
    exit_after: Option<u32>,
    solids: Vec<narwhal_host::exact::Source>,
    maximize: bool,
    bare: bool,
    orbit_frames: Option<u32>,
}

/// OURS: the pointer travel per frame of `--orbit-frames` (a brisk right-button drag).
const ORBIT_STEP_PX: f64 = 4.0;

/// Frames of `--orbit-frames` left out of its figures (the first frames build pipelines,
/// buffers and the scene cache).
const ORBIT_WARMUP: usize = 10;

/// The pointer shape last given to the window: a shape is set only when it changes.
/// Setting it on every motion asked the window system for a cursor update per event
/// (on macOS each one invalidates the window's cursor rectangles), during every orbit
/// drag (OURS, #1599).
#[derive(Default)]
struct ShownShape(Option<narwhal_host::app::PointerShape>);

impl ShownShape {
    /// `shape` when the window must be given it (it differs from the one shown).
    fn change(
        &mut self,
        shape: narwhal_host::app::PointerShape,
    ) -> Option<narwhal_host::app::PointerShape> {
        (self.0 != Some(shape)).then(|| {
            self.0 = Some(shape);
            shape
        })
    }
}

/// A running `--orbit-frames` profile: frames still to turn, and the gaps between the
/// frames presented so far.
struct OrbitRun {
    left: u32,
    last: Option<Instant>,
    gaps: Vec<std::time::Duration>,
}

impl OrbitRun {
    /// `frames=N median=<ms> p95=<ms> max=<ms>` over the gaps after the warm-up.
    fn summary(&self) -> String {
        let mut t: Vec<f64> = self
            .gaps
            .iter()
            .skip(ORBIT_WARMUP)
            .map(|d| d.as_secs_f64() * 1e3)
            .collect();
        t.sort_by(f64::total_cmp);
        let at = |q: usize| t.get((t.len() * q / 100).min(t.len().saturating_sub(1)));
        match (at(50), at(95), t.last()) {
            (Some(m), Some(p), Some(x)) => {
                format!(
                    "frames={} median={m:.2}ms p95={p:.2}ms max={x:.2}ms",
                    t.len()
                )
            }
            _ => format!("frames={} (too few to measure)", t.len()),
        }
    }
}

enum Ev {
    Type(String),
    Cursor(f64, f64),
    Click(f64, f64),
    /// A left drag: press at the first point, move, release at the second.
    Drag(f64, f64, f64, f64),
    /// A left press with no release (a drag in progress when the frame is taken).
    Press(f64, f64),
    /// A right press with no release (opens press-time menus, e.g. a Library tile's).
    RPress(f64, f64),
    /// Let `ms` of wall time pass, then run the timed UI (hover tooltips).
    Wait(u64),
}

fn replay(app: &mut App, events: &[Ev]) {
    for e in events {
        match e {
            Ev::Type(t) => app.type_text(t),
            Ev::Cursor(x, y) => app.cursor(*x, *y),
            Ev::Click(x, y) => app.click(*x, *y),
            Ev::Press(x, y) => app.press_with(*x, *y, false, false),
            Ev::RPress(x, y) => {
                app.cursor(*x, *y);
                let right = narwhal_host_chrome::PointerButton::Right;
                app.nav_press(*x, *y, right).unwrap_or_default()
            }
            Ev::Wait(ms) => {
                // The timed UI ticks at 1/60 s through the wait, like the window loop.
                let end = Instant::now() + std::time::Duration::from_millis(*ms);
                let mut c = app.library_tick(Instant::now());
                while Instant::now() < end {
                    std::thread::sleep(std::time::Duration::from_millis(16));
                    c = app.library_tick(Instant::now());
                    app.menu_tip_tick(Instant::now());
                }
                c
            }
            Ev::Drag(x0, y0, x1, y1) => {
                app.press_with(*x0, *y0, false, false);
                app.cursor(*x1, *y1);
                app.release(*x1, *y1)
            }
        };
    }
}

fn xy(v: &str, what: &str) -> Result<(f64, f64), String> {
    let (x, y) = v.split_once(',').ok_or(format!("{what} X,Y"))?;
    Ok((
        x.parse().map_err(|_| format!("bad {what} x"))?,
        y.parse().map_err(|_| format!("bad {what} y"))?,
    ))
}

fn parse() -> Result<Args, String> {
    parse_from(std::env::args_os().skip(1))
}

fn parse_from(arguments: impl IntoIterator<Item = std::ffi::OsString>) -> Result<Args, String> {
    let mut a = Args {
        file: None,
        headless: false,
        out: None,
        size: (1280, 800),
        size_given: false,
        mode: Mode::Shaded,
        picks: Vec::new(),
        frames: 0,
        fixture: None,
        events: Vec::new(),
        exit_after: None,
        orbit_frames: None,
        solids: Vec::new(),
        maximize: false,
        bare: false,
    };
    let mut it = arguments.into_iter();
    while let Some(raw) = it.next() {
        if !raw.as_encoded_bytes().starts_with(b"--") && a.file.is_none() {
            a.file = Some(raw.into());
            continue;
        }
        let arg = raw.to_str().ok_or("option is not valid Unicode")?;
        let mut value = || {
            it.next()
                .ok_or(format!("{arg} needs a value"))?
                .into_string()
                .map_err(|_| format!("{arg} value is not valid Unicode"))
        };
        match arg {
            "--headless" => a.headless = true,
            "--maximize" => a.maximize = true,
            "--bare" => a.bare = true,
            "--out" => a.out = Some(value()?.into()),
            "--size" => {
                let v = value()?;
                let (w, h) = v.split_once('x').ok_or("--size WxH")?;
                a.size_given = true;
                a.size = (
                    w.parse().map_err(|_| "bad width")?,
                    h.parse().map_err(|_| "bad height")?,
                );
            }
            "--mode" => {
                let m = value()?;
                a.mode = narwhal_host::mode_named(&m).ok_or(format!("unknown mode {m}"))?;
            }
            "--pick" => {
                let v = value()?;
                let (x, y) = v.split_once(',').ok_or("--pick X,Y")?;
                a.picks.push((
                    x.parse().map_err(|_| "bad x")?,
                    y.parse().map_err(|_| "bad y")?,
                ));
            }
            "--type" => a.events.push(Ev::Type(
                value()?
                    .replace("\\n", "\n")
                    .replace("\\t", "\t")
                    .replace("\\e", "\u{1b}"),
            )),
            "--cursor" => {
                let (x, y) = xy(&value()?, "--cursor")?;
                a.events.push(Ev::Cursor(x, y))
            }
            "--click" => {
                let (x, y) = xy(&value()?, "--click")?;
                a.events.push(Ev::Click(x, y))
            }
            "--press" => {
                let (x, y) = xy(&value()?, "--press")?;
                a.events.push(Ev::Press(x, y))
            }
            "--rpress" => {
                let (x, y) = xy(&value()?, "--rpress")?;
                a.events.push(Ev::RPress(x, y))
            }
            "--wait" => a
                .events
                .push(Ev::Wait(value()?.parse().map_err(|_| "bad --wait")?)),
            "--drag" => {
                let v = value()?;
                let (a0, b0) = v.split_once(';').ok_or("--drag x0,y0;x1,y1")?;
                let ((x0, y0), (x1, y1)) = (xy(a0, "--drag")?, xy(b0, "--drag")?);
                a.events.push(Ev::Drag(x0, y0, x1, y1))
            }
            "--exit-after-frames" => {
                a.exit_after = Some(value()?.parse().map_err(|_| "bad --exit-after-frames")?)
            }
            "--recipe" => {
                let f = value()?;
                let json = std::fs::read_to_string(&f).map_err(|e| format!("{f}: {e}"))?;
                a.solids.push(narwhal_host::exact::Source::Recipe(json));
            }
            "--master" => {
                let f = value()?;
                let bytes = std::fs::read(&f).map_err(|e| format!("{f}: {e}"))?;
                a.solids.push(narwhal_host::exact::Source::Master(bytes));
            }
            "--orbit-frames" => {
                a.orbit_frames = Some(value()?.parse().map_err(|_| "bad --orbit-frames")?)
            }
            "--frames" => a.frames = value()?.parse().map_err(|_| "bad --frames")?,
            "--write-fixture" => a.fixture = Some(value()?.into()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(a)
}

type Authority = narwhal_host::authority::Authority;
type Loaded = (Scene, Option<Authority>, Option<String>);

/// The startup document: an opened file is the authoritative document (host_document)
/// and its display cache, decoded by host_document; no file is a new document.
fn load(args: &Args) -> Result<Loaded, String> {
    let t = Instant::now();
    let (mut doc, authority, error) = match &args.file {
        // RT-06: deliberate Open vs Import; a foreign file is imported after the app
        // exists (App::startup_import), never handed to the .3dm reader.
        Some(f) => match narwhal_host::file_entry::classify(f) {
            Err(e) => (document::Document::default(), None, Some(e)),
            Ok(narwhal_host::file_entry::Kind::Import) => {
                (document::Document::default(), None, None)
            }
            Ok(narwhal_host::file_entry::Kind::Open) => match Authority::open(f) {
                Ok((a, shown)) => (shown, Some(a), None),
                Err(e) => (
                    document::Document::default(),
                    None,
                    Some(format!("Open: {}: {e}", f.display())),
                ),
            },
        },
        None => (document::Document::default(), None, None),
    };
    for (k, s) in args.solids.iter().enumerate() {
        // Ids distinct from the edit history's (`nwhost` suffix) and the file's.
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&(k as u64).to_le_bytes());
        id[8..].copy_from_slice(b"nwsolid\x80");
        doc.objects.push(document::Object {
            id,
            color: narwhal_host::edit::DEFAULT_COLOR,
            geometry: document::Geometry::Solid(s.clone()),
        });
    }
    let read_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let view_h = ui::viewport_height(args.size.1);
    let mut scene = Scene::new(doc, args.size.0 as f64, view_h as f64);
    scene.maximize(args.maximize);
    for (id, why) in scene.exact.errors(&scene.doc) {
        eprintln!("solid {id} is not displayed: {why}");
    }
    println!(
        "loaded objects={} triangles={} wires={} read_ms={read_ms:.1} display_ms={:.1}",
        scene.doc.objects.len(),
        scene.shaded.triangles.len(),
        scene.wires.owner.len(),
        t.elapsed().as_secs_f64() * 1e3
    );
    Ok((scene, authority, error))
}

/// RT-06: finishes the startup file once the app exists: `opened` is the loader's
/// Open failure (already on the command line); a foreign file is imported now.
fn startup_file(app: &mut App, args: &Args, opened: Option<String>) -> Result<(), String> {
    if let Some(e) = opened {
        return Err(e);
    }
    match &args.file {
        Some(f) => app.startup_import(f.clone()),
        None => Ok(()),
    }
}

/// OURS: the Save preview is rendered at this size; narwhal-document-core scales it to
/// the openNURBS preview size, as the app does.
const THUMBNAIL: (u32, u32) = (600, 400);

fn make_app(loaded: Loaded, mode: Mode, height: u32) -> App {
    let mut app = make_app_inner(loaded, mode, height);
    // Its own GPU device, made on the first Save only.
    let mut gpu: Option<Gpu> = None;
    app.thumbnail = Some(Box::new(move |scene: &Scene, mode: Mode| {
        if gpu.is_none() {
            gpu = Some(Gpu::new(None, Gpu::instance())?);
        }
        let g = gpu.as_ref().expect("made above");
        let (w, h) = THUMBNAIL;
        Ok((w, h, scene.thumbnail(g, mode, w, h)))
    }));
    app
}

fn make_app_inner(loaded: Loaded, mode: Mode, height: u32) -> App {
    let (scene, authority, error) = loaded;
    let mut app = match authority {
        Some(a) => App::open(a, scene, mode, height),
        None => App::new(scene, mode, height),
    };
    if let Some(e) = error {
        eprintln!("narwhal-host: {e}");
        app.hud.cmd.message(e);
    }
    app
}

fn report_picks(scene: &mut Scene, args: &Args) {
    for &(x, y) in &args.picks {
        let hit = if args.mode == Mode::Wireframe {
            let empty = Default::default();
            let cam = &scene.views[scene.view_at(x, y).unwrap_or(scene.active)].camera;
            narwhal_host::pick::pick(cam, &empty, &scene.wires, x, y)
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
    let loaded = load(&args)?;
    let gpu = Gpu::new(None, Gpu::instance())?;
    println!(
        "adapter {} ({:?})",
        gpu.adapter_info.name, gpu.adapter_info.backend
    );
    let opened = loaded.2.clone();
    let mut app = make_app(loaded, args.mode, args.size.1);
    if !args.bare {
        app.enable_chrome()?;
    } else {
        app.hud.view_gizmo_enabled = false;
    }
    // RT-06: a startup file that failed fails the run (non-zero exit), not exit 0.
    startup_file(&mut app, &args, opened)?;
    app.hud.follow_interface_scale = true;
    app.resize(args.size.0, args.size.1);
    let target = Offscreen::new(&gpu, args.size.0, args.size.1);
    let mut overlay = narwhal_host::ui::Overlay::new(&gpu, narwhal_host::render::UI_FORMAT)?;
    overlay.register_icons(&gpu, &mut app.hud);
    // Lay the UI out once so clicks hit-test what a frame would show.
    overlay.list(&mut app.hud, args.size.0, args.size.1)?;
    for e in &args.events {
        replay(&mut app, std::slice::from_ref(e));
        // Sync between scripted events, as the window loop's frames do, so a
        // click sees the exact display a frame would show (edge picking
        // against a just-created solid otherwise always misses).
        app.sync();
        app.scene.rebuild();
        overlay.list(&mut app.hud, args.size.0, args.size.1)?;
    }
    // A scripted ViewCaptureToFile is written now (the headless frame's GPU).
    narwhal_host::app::service_capture(&mut app, &gpu);
    let mut renderer = Renderer::new(&gpu, narwhal_host::render::viewport_format(&gpu));
    renderer.mode = app.mode;
    app.scene.upload(&gpu, &mut renderer);
    app.scene
        .draw(&gpu, &renderer, &target.color_view, &target.depth_view);
    overlay.paint(
        &gpu,
        &mut app.hud,
        &target.ui_view,
        args.size.0,
        args.size.1,
    )?;
    let pixels = target.read(&gpu);
    println!(
        "first_frame_ms={:.1}",
        started.elapsed().as_secs_f64() * 1e3
    );
    println!(
        "document objects={} prompt={:?} last={:?}",
        app.scene.doc.objects.len(),
        app.prompt(),
        app.hud.cmd.transcript().last()
    );
    if args.frames > 0 {
        let t = Instant::now();
        for _ in 0..args.frames {
            app.scene.camera_mut().orbit(2.0, 0.0);
            app.scene
                .draw(&gpu, &renderer, &target.color_view, &target.depth_view);
            let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        }
        println!(
            "frame_ms={:.3} over {} frames",
            t.elapsed().as_secs_f64() * 1e3 / args.frames as f64,
            args.frames
        );
    }
    report_picks(&mut app.scene, &args);
    if let Some(out) = &args.out {
        let image = narwhal_document_core::png::Rgba::new(args.size.0, args.size.1, pixels)?;
        std::fs::write(out, narwhal_document_core::png::encode(&image))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

mod window {
    use super::*;
    use narwhal_host::app::{Changed, Clipboard};
    use narwhal_host::buttons::{Button, Release};
    use narwhal_host::camera::{MOD_ALT, MOD_CTRL, MOD_SHIFT};
    use narwhal_host::keys;
    use winit::application::ApplicationHandler;
    use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    use winit::keyboard::ModifiersState;
    use winit::window::{Window, WindowId};

    struct Live {
        window: Arc<Window>,
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        gpu: Gpu,
        renderer: Renderer,
        overlay: narwhal_host::ui::Overlay,
        depth: wgpu::TextureView,
        /// The viewports' image between chrome-only frames (None: the surface cannot
        /// be a copy destination, so every frame draws the scene).
        cache: Option<narwhal_host::SceneCache>,
        /// Builds uploads off the event loop (a real session; None: built here).
        builder: Option<narwhal_host::render::BuildWorker>,
        /// An upload was asked for while one was building: built again when it lands.
        upload_pending: bool,
    }

    /// Uploads the scene: built on the display worker when there is one (the current
    /// buffers keep drawing until it lands, [`finish_builds`]), else here.
    fn upload_live(live: &mut Live, scene: &narwhal_host::Scene) {
        let Some(w) = &mut live.builder else {
            scene.upload(&live.gpu, &mut live.renderer);
            return;
        };
        if live.renderer.building() {
            live.upload_pending = true;
            return;
        }
        let job = live
            .renderer
            .begin_build(scene.upload_input(live.renderer.mode));
        w.send_upload(job);
        // The transient previews are not built on the worker (a drag's shows at once).
        scene.upload_previews(&live.gpu, &mut live.renderer);
    }

    /// Commits the display worker's finished builds (waiting for every one when `wait`);
    /// true when one landed.
    fn finish_builds(live: &mut Live, scene: &mut narwhal_host::Scene, wait: bool) -> bool {
        use narwhal_host::render::WorkerDone;
        let mut landed = false;
        loop {
            let Some(w) = &mut live.builder else {
                return landed;
            };
            let Some(d) = (if wait { w.take() } else { w.try_take() }) else {
                return landed;
            };
            match d {
                WorkerDone::Upload(b) => {
                    let origin = live.renderer.origin();
                    live.renderer.commit(&live.gpu, *b);
                    scene.upload_pictures(&live.gpu, &mut live.renderer);
                    if live.renderer.origin() != origin {
                        scene.upload_previews(&live.gpu, &mut live.renderer);
                    }
                    landed = true;
                }
                WorkerDone::Display(d) => {
                    if scene.take_display(*d) {
                        live.upload_pending = true;
                    }
                }
            }
            if live.upload_pending && !live.renderer.building() {
                live.upload_pending = false;
                upload_live(live, scene);
            }
        }
    }

    /// The system clipboard (arboard), falling back to an in-process one.
    struct SystemClipboard {
        system: Option<arboard::Clipboard>,
        memory: Option<String>,
    }

    impl Clipboard for SystemClipboard {
        fn get(&mut self) -> Option<String> {
            match &mut self.system {
                Some(c) => c.get_text().ok().or_else(|| self.memory.clone()),
                None => self.memory.clone(),
            }
        }
        fn set(&mut self, text: String) {
            if let Some(c) = &mut self.system {
                let _ = c.set_text(text.clone());
            }
            self.memory = Some(text);
        }
        fn get_image(&mut self) -> Option<(u32, u32, Vec<u8>)> {
            let i = self.system.as_mut()?.get_image().ok()?;
            Some((i.width as u32, i.height as u32, i.bytes.into_owned()))
        }
        fn set_image(&mut self, width: u32, height: u32, rgba: Vec<u8>) -> Result<(), String> {
            let c = self
                .system
                .as_mut()
                .ok_or("no system clipboard is available for images")?;
            c.set_image(arboard::ImageData {
                width: width as usize,
                height: height as usize,
                bytes: rgba.into(),
            })
            .map_err(|e| e.to_string())
        }
    }

    pub struct Win {
        app: App,
        live: Option<Live>,
        mods: ModifiersState,
        cursor: (f64, f64),
        /// Right/middle presses: drags navigate, stationary clicks are commands.
        buttons: narwhal_host::buttons::Buttons,
        /// X wheel button press/release pairs folded into one notch.
        wheel_pairs: narwhal_host::buttons::WheelPairs,
        /// An input method is composing (its keys are not typed).
        preedit: bool,
        /// The IME cursor area last given to the window (I-F10).
        ime_area: Option<[f64; 4]>,
        started: Instant,
        error: Option<String>,
        exit_after: Option<u32>,
        /// `--orbit-frames`: the orbit being profiled.
        orbit: Option<OrbitRun>,
        shape: ShownShape,
        size: (u32, u32),
        size_given: bool,
        presented: u32,
        events: Vec<Ev>,
        instance: narwhal_platform_host::instance::Receiver,
        /// P-H9: the welcome window's request file, when the welcome started this host.
        welcome: Option<narwhal_host::app::WelcomeChannel>,
        /// Keep taking the X keyboard focus back until then after a system chooser
        /// closed: the portal's dialog closes asynchronously after it answers, so one
        /// request right after the answer can be undone (MEASURED mouse_qa save_import,
        /// no window manager: Ctrl+S and Import typed 2.5 s after SaveAs reached no
        /// window in 1 of 2 runs with a single request).
        refocus_until: Option<Instant>,
        /// The window has the keyboard focus (winit Focused events).
        focused: bool,
    }

    /// X11: give the window the keyboard focus directly. `focus_window` only asks the
    /// window manager (_NET_ACTIVE_WINDOW); with none, or one that refuses, the keys
    /// stayed with the closed chooser (today's app, Blender, sets the input focus itself).
    #[cfg(target_os = "linux")]
    /// `retry`: a later re-take after a chooser closed, done only on a screen with no
    /// window manager (with one, `focus_window` already asked it, and re-taking could
    /// pull the keyboard from a window the person moved to).
    fn take_x11_focus(window: &winit::window::Window, retry: bool) {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, InputFocus};
        let id = match window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Xlib(h)) => h.window as u32,
            Ok(RawWindowHandle::Xcb(h)) => h.window.get(),
            _ => return,
        };
        if let Ok((conn, screen)) = x11rb::connect(None) {
            if retry {
                let root = conn.setup().roots[screen].root;
                let wm = conn
                    .intern_atom(true, b"_NET_SUPPORTING_WM_CHECK")
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .filter(|a| a.atom != 0)
                    .and_then(|a| {
                        conn.get_property(false, root, a.atom, AtomEnum::WINDOW, 0, 1)
                            .ok()?
                            .reply()
                            .ok()
                    })
                    .is_some_and(|r| r.value_len > 0);
                if wm {
                    return;
                }
            }
            // Only when the focus is elsewhere: a needless SetInputFocus still sends the
            // window focus events.
            let now = conn
                .get_input_focus()
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| r.focus);
            if now != Some(id) {
                let _ = conn.set_input_focus(InputFocus::PARENT, id, x11rb::CURRENT_TIME);
                let _ = conn.flush();
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn take_x11_focus(_: &winit::window::Window, _: bool) {}

    impl Win {
        fn now_ms(&self) -> f64 {
            self.started.elapsed().as_secs_f64() * 1e3
        }

        fn mods(&self) -> u32 {
            (if self.mods.control_key() { MOD_CTRL } else { 0 })
                | (if self.mods.shift_key() { MOD_SHIFT } else { 0 })
                | (if self.mods.alt_key() { MOD_ALT } else { 0 })
        }

        /// A press in the window while it lacks the keyboard: take it. A window manager
        /// focuses on click itself; with none (or after the welcome window, which held
        /// the keyboard, hid) nothing did, and every key -- Delete included -- went
        /// nowhere (MEASURED: launched through narwhal-welcome on a WM-less X screen,
        /// the X focus fell back to PointerRoot and no key reached the host even after
        /// clicking its viewport).
        fn focus_on_press(&mut self) {
            if self.focused {
                return;
            }
            keys::log(|| "press while unfocused: taking the keyboard".into());
            if let Some(live) = &self.live {
                live.window.focus_window();
                take_x11_focus(&live.window, false);
            }
        }

        fn mouse_input(&mut self, button: MouseButton, state: ElementState) {
            match (button, state) {
                (MouseButton::Right, ElementState::Pressed) => {
                    let (x, y) = self.cursor;
                    let right = narwhal_host_chrome::PointerButton::Right;
                    match self.app.nav_press_changed(x, y, right) {
                        Err(c) => {
                            self.apply(c);
                            return;
                        }
                        // The press activated another pane: show it now (MEASURED
                        // today: a right-button hold on Top makes Top active at once).
                        Ok(c) => self.apply(c),
                    }
                    let now = self.now_ms();
                    self.buttons.press(Button::Right, x, y, now);
                }
                (MouseButton::Right, ElementState::Released) => {
                    let now = self.now_ms();
                    let c = match self.buttons.release(Button::Right, now) {
                        Release::Enter => self.app.right_click(),
                        Release::ContextMenu => self.app.context_menu(),
                        _ => return,
                    };
                    self.apply(c);
                }
                (MouseButton::Middle, ElementState::Pressed) => {
                    let (x, y) = self.cursor;
                    let middle = narwhal_host_chrome::PointerButton::Middle;
                    match self.app.nav_press_changed(x, y, middle) {
                        Err(c) => {
                            self.apply(c);
                            return;
                        }
                        // The press activated another pane: show it now (MEASURED
                        // today: a right-button hold on Top makes Top active at once).
                        Ok(c) => self.apply(c),
                    }
                    let now = self.now_ms();
                    self.buttons.press(Button::Middle, x, y, now);
                }
                (MouseButton::Middle, ElementState::Released) => {
                    let now = self.now_ms();
                    if self.buttons.release(Button::Middle, now) == Release::MiddleClick {
                        let c = self.app.middle_click();
                        self.apply(c);
                    }
                }
                (MouseButton::Left, ElementState::Pressed) => {
                    let (x, y) = self.cursor;
                    let (shift, ctrl) = (self.mods.shift_key(), self.mods.control_key());
                    let on_row = self
                        .live
                        .as_ref()
                        .is_some_and(|l| self.app.hud.completion_row_at(x, y, l.config.height));
                    if on_row {
                        self.present_without_completions();
                    }
                    let c = self.app.press_with(x, y, shift, ctrl);
                    self.apply(c);
                }
                (MouseButton::Left, ElementState::Released) => {
                    let (x, y) = self.cursor;
                    let c = self.app.release(x, y);
                    self.apply(c);
                }
                _ => {}
            }
        }

        fn apply(&mut self, mut c: Changed) {
            if std::mem::take(&mut self.app.refocus) {
                if let Some(live) = &self.live {
                    live.window.focus_window();
                    take_x11_focus(&live.window, false);
                }
                self.refocus_until = Some(Instant::now() + std::time::Duration::from_secs(10));
            }
            if let Some(on) = self.app.window_fullscreen.take() {
                // Fullscreen (#1865): borderless on the current monitor, or back.
                if let Some(live) = &self.live {
                    live.window
                        .set_fullscreen(on.then_some(winit::window::Fullscreen::Borderless(None)));
                }
            }
            if let Some(live) = &mut self.live {
                // ViewCaptureToFile: rendered offscreen with the window's GPU.
                narwhal_host::app::service_capture(&mut self.app, &live.gpu);
                // An AI viewport image the person allowed: rendered the same way.
                if let Some(more) = narwhal_host::app::service_ai_capture(&mut self.app, &live.gpu)
                {
                    c.redraw |= more.redraw;
                    c.upload |= more.upload;
                    c.geometry |= more.geometry;
                }
                if std::mem::take(&mut self.app.scene.preview_dirty) {
                    if let Some(cache) = &mut live.cache {
                        cache.invalidate();
                    }
                    self.app
                        .scene
                        .upload_previews(&live.gpu, &mut live.renderer);
                    live.window.request_redraw();
                }
                if std::mem::take(&mut self.app.scene.moving_dirty) {
                    // A Gumball move drawn by the renderer: the selection it hides and
                    // moves must be the one its buffers were built for.
                    let moving = self.app.scene.moving;
                    if moving.is_some()
                        && (live.renderer.building()
                            || live.renderer.uploaded_selection()
                                != self.app.scene.drawn_selected())
                    {
                        finish_builds(live, &mut self.app.scene, true);
                        if live.renderer.uploaded_selection() != self.app.scene.drawn_selected() {
                            self.app.scene.upload(&live.gpu, &mut live.renderer);
                        }
                    }
                    let applied = c.upload || c.geometry || self.app.scene.upload_dirty;
                    if moving.is_none() && applied {
                        // An applied move: drawn moved until its result is uploaded.
                        live.renderer.end_moving_after_next_build();
                    } else {
                        live.renderer.set_moving(moving);
                    }
                    if let Some(cache) = &mut live.cache {
                        cache.invalidate();
                    }
                    live.window.request_redraw();
                }
                if std::mem::take(&mut self.app.scene.preview_matrix_dirty) {
                    // A Gumball move: only the moved preview's matrix (no upload).
                    if let Some(cache) = &mut live.cache {
                        cache.invalidate();
                    }
                    live.renderer
                        .set_preview_matrix(self.app.scene.preview.matrix());
                    live.window.request_redraw();
                }
                self.app.sync_pick_highlight();
                c.upload |= std::mem::take(&mut self.app.scene.upload_dirty);
                if c.upload || c.geometry {
                    if let Some(cache) = &mut live.cache {
                        cache.invalidate();
                    }
                    live.renderer.mode = self.app.mode;
                    upload_live(live, &self.app.scene);
                }
                if c.redraw || c.upload || c.geometry {
                    live.window.request_redraw();
                }
            }
            // A file command deferred its system chooser: present the frame with its
            // echo and help line first, then open the (blocking) chooser.
            if self.app.deferred_file.is_some() {
                self.redraw();
                let next = self.app.run_deferred_file();
                self.apply(next);
            }
        }

        /// Input that may start a command: present a frame with the completion list
        /// closed first. A system chooser blocks this loop, so the frame on screen
        /// while it is open is the last one presented; today's list closes when a
        /// command starts or a dialog opens (MEASURED mouse_qa files/open_fixture 01).
        fn present_without_completions(&mut self) {
            if self.app.hud.completions.is_empty() || self.live.is_none() {
                return;
            }
            self.app.hud.completions_hidden = true;
            self.redraw();
            self.app.hud.completions_hidden = false;
        }

        fn redraw(&mut self) {
            let _t = narwhal_host::perf::span("frame");
            if let Some(live) = &mut self.live {
                // (With a display worker the rescaled display is built there first.)
                if self.app.scene.refresh_wires() && !self.app.scene.background_builds {
                    upload_live(live, &self.app.scene);
                    if let Some(c) = &mut live.cache {
                        c.invalidate();
                    }
                }
                if live.gpu.take_out_of_memory() {
                    // Degrade, never panic: drop the cached scene image (it is rebuilt
                    // on demand) and keep drawing the scene directly.
                    eprintln!("[narwhal-host] GPU out of memory: scene cache dropped");
                    live.cache = None;
                }
                // The CPU work that needs no window image first (the views into the
                // scene cache, the overlay's paint list): waiting for an image then
                // overlaps it. MEASURED 200 objects, hidden QA screen: a 12-14 ms wait
                // for the image, then the frame's own work, made 18-19 ms orbit frames.
                let (w, h) = (live.config.width, live.config.height);
                if let Some(cache) = &mut live.cache {
                    cache.prepare(
                        &self.app.scene,
                        &live.gpu,
                        &live.renderer,
                        &live.depth,
                        (w, h, live.config.format),
                        live.config.view_formats.first().copied(),
                    );
                }
                let _p = narwhal_host::perf::span("overlay");
                let list = live.overlay.prepare(&live.gpu, &mut self.app.hud, w, h);
                drop(_p);
                let _a = narwhal_host::perf::span("acquire");
                let frame = match live.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(f)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
                    _ => {
                        live.surface.configure(&live.gpu.device, &live.config);
                        return;
                    }
                };
                drop(_a);
                let view = frame.texture.create_view(&Default::default());
                let viewport = frame.texture.create_view(&wgpu::TextureViewDescriptor {
                    format: live.config.view_formats.first().copied(),
                    ..Default::default()
                });
                match &mut live.cache {
                    Some(cache) => cache.present(
                        &self.app.scene,
                        &live.gpu,
                        &live.renderer,
                        &live.depth,
                        &frame.texture,
                        live.config.view_formats.first().copied(),
                    ),
                    None => self
                        .app
                        .scene
                        .draw(&live.gpu, &live.renderer, &viewport, &live.depth),
                }
                let _p = narwhal_host::perf::span("overlay");
                if let Err(e) = list.and_then(|l| live.overlay.paint_list(&live.gpu, &view, &l)) {
                    eprintln!("[narwhal-host] {e}");
                    self.error.get_or_insert(e);
                }
                drop(_p);
                let _q = narwhal_host::perf::span("present");
                live.gpu.queue.present(frame);
                drop(_q);
                self.presented += 1;
                // I-F10: the IME candidate window follows the command line's caret
                // (a focused panel field keeps the platform default: not placed yet).
                if let Some(r) = self.app.ime_cursor_area() {
                    if self.ime_area != Some(r) {
                        self.ime_area = Some(r);
                        live.window.set_ime_cursor_area(
                            winit::dpi::PhysicalPosition::new(r[0], r[1]),
                            winit::dpi::PhysicalSize::new((r[2] - r[0]).max(1.0), r[3] - r[1]),
                        );
                    }
                }
                if self.presented == 1 {
                    // The welcome fades out on this line (welcome READY_MARKER).
                    eprintln!("{}", narwhal_host::app::READY_MARKER);
                }
            }
        }
    }

    impl ApplicationHandler for Win {
        /// The AI link is serviced every loop turn; while one is attached the loop wakes
        /// at least every 50 ms (OURS) so requests are answered without input events.
        fn about_to_wait(&mut self, el: &ActiveEventLoop) {
            let _t = narwhal_host::perf::span("idle");
            if let Some(until) = self.refocus_until {
                if Instant::now() >= until {
                    self.refocus_until = None;
                } else if let Some(live) = &self.live {
                    take_x11_focus(&live.window, true);
                }
            }
            // Poll the private mailbox even when idle; never overwrite a save prompt.
            if !self.app.file_entry_busy() && self.presented > 0 {
                let (lines, take) = self
                    .welcome
                    .as_mut()
                    .map_or((None, false), |w| w.poll_keyboard());
                if take {
                    // The welcome window held the keyboard and hides now: take it back
                    // (not every window manager gives it to this window, and none does
                    // without a window manager).
                    keys::log(|| "welcome request/close: taking the keyboard".into());
                    self.app.refocus = true;
                }
                if let (Some(lines), Some(w)) = (lines, self.welcome.as_ref()) {
                    let c = self.app.welcome_request(&lines, w);
                    self.apply(c);
                } else if take {
                    let c = self.app.welcome_closed();
                    self.apply(c);
                }
            }
            if !self.app.file_entry_busy() {
                match self.instance.receive() {
                    Ok(Some(request)) => {
                        if let Some(path) = &request.path {
                            let c = self.app.request_file(path.clone());
                            self.apply(c);
                        }
                        if let Err(e) = request.acknowledge() {
                            eprintln!("file open request: {e}");
                        }
                        if let Some(live) = &self.live {
                            live.window.focus_window();
                        }
                    }
                    Ok(None) => {}
                    Err(e) => self.app.hud.cmd.message(format!("File open request: {e}")),
                }
            }
            el.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                Instant::now() + std::time::Duration::from_millis(50),
            ));
            if self.app.automation.is_some() {
                let c = self.app.automation_frame();
                self.apply(c);
                el.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                    Instant::now() + std::time::Duration::from_millis(50),
                ));
            }
            if self.app.ai_busy() {
                // A turn in flight: its reply is taken within 50 ms (OURS) of arriving.
                let c = self.app.ai_frame();
                self.apply(c);
                if self.app.ai_busy() {
                    el.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                        Instant::now() + std::time::Duration::from_millis(50),
                    ));
                }
            }
            // SelLast: note objects made by click-finished commands, Paste, Import.
            self.app.note_created();
            // P-E6: the Library tile tooltip after the hover delay.
            let c = self.app.library_tick(Instant::now());
            self.apply(c);
            // A menu row's tooltip after Blender's delay.
            let c = self.app.menu_tip_tick(Instant::now());
            self.apply(c);
            // A running Turntable (#1578) turns its view.
            let c = self.app.view_session_tick(Instant::now());
            self.apply(c);
            // An exact effect computed on its worker is committed here (one Undo step).
            let c = self.app.exact_jobs_poll();
            self.apply(c);
            // A turned Gumball frame's exact box measured on its worker re-shows it.
            let c = self.app.frame_boxes_poll();
            self.apply(c);
            // Repeat (#1611): a finished repeated command starts again.
            let c = self.app.repeat_poll();
            self.apply(c);
            // A Library insert placed on its worker is committed here (one Undo step).
            let c = self.app.library_jobs_poll();
            self.apply(c);
            // Exact displays tessellated off this thread swap in as they arrive.
            if self.app.scene.poll_exact() {
                self.app.exact_arrived();
                self.apply(Changed {
                    redraw: true,
                    geometry: false,
                    // With a display worker the new display is built there first.
                    upload: !self.app.scene.background_builds,
                });
            }
            if self.app.scene.exact_busy() {
                el.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                    Instant::now() + std::time::Duration::from_millis(16),
                ));
            }
            if self.app.library_animating()
                || self.app.library_inserting()
                || self.app.exact_job_running()
                || self.app.frame_boxes_busy()
                || self.app.view_session_animating()
            {
                // The hover fade steps at 1/60 s (ui_core HOVER_TICK_INTERVAL_S).
                el.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                    Instant::now() + std::time::Duration::from_millis(16),
                ));
            }
            // Startup jobs and a load in flight (#1136): polled, never waited for.
            if self.app.jobs_pending() {
                let c = self.app.service_jobs();
                self.apply(c);
            }
            if let Err(e) = self.app.autosave_tick(Instant::now()) {
                self.app.hud.cmd.message(format!("AutoSave: {e}"));
            }
            // D13: a background Save whose write is done finishes on this thread.
            if self.app.save_poll() {
                self.apply(Changed {
                    redraw: true,
                    geometry: false,
                    upload: false,
                });
            }
            // Uploads built on the display worker swap in as they land.
            if let Some(live) = &mut self.live {
                if let Some(w) = &mut live.builder {
                    if let Some(job) = self.app.scene.display_job() {
                        w.send(job);
                    }
                }
                if finish_builds(live, &mut self.app.scene, false) {
                    if let Some(c) = &mut live.cache {
                        c.invalidate();
                    }
                    live.window.request_redraw();
                }
                if live.builder.as_ref().is_some_and(|w| w.in_flight > 0) {
                    el.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                        Instant::now() + std::time::Duration::from_millis(4),
                    ));
                }
            }
        }

        fn resumed(&mut self, el: &ActiveEventLoop) {
            if self.live.is_some() {
                return;
            }
            let start = narwhal_host::window_start(self.size_given.then_some(self.size));
            let attrs = Window::default_attributes()
                .with_title(narwhal_host::app::WINDOW_TITLE)
                .with_inner_size(winit::dpi::LogicalSize::new(start.size.0, start.size.1))
                .with_maximized(start.maximized);
            let window = match el.create_window(attrs) {
                Ok(w) => Arc::new(w),
                Err(e) => {
                    self.error = Some(e.to_string());
                    el.exit();
                    return;
                }
            };
            let instance = Gpu::instance_for_display(Box::new(el.owned_display_handle()));
            let surface = match instance.create_surface(window.clone()) {
                Ok(s) => s,
                Err(e) => {
                    self.error = Some(e.to_string());
                    el.exit();
                    return;
                }
            };
            let dev = match Gpu::new(Some(&surface), instance) {
                Ok(g) => g,
                Err(e) => {
                    self.error = Some(e);
                    el.exit();
                    return;
                }
            };
            let size = window.inner_size();
            let caps = surface.get_capabilities(dev.adapter());
            let format = caps
                .formats
                .iter()
                .copied()
                .find(|f| !f.is_srgb())
                .unwrap_or(caps.formats[0]);
            let srgb_view = Some(format.add_srgb_suffix()).filter(|s| {
                *s != format
                    && dev
                        .adapter()
                        .get_downlevel_capabilities()
                        .flags
                        .contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS)
            });
            // The viewport image is copied in from the scene cache on chrome-only frames.
            let copy_in = caps.usages.contains(wgpu::TextureUsages::COPY_DST);
            let config = wgpu::SurfaceConfiguration {
                usage: if copy_in {
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST
                } else {
                    wgpu::TextureUsages::RENDER_ATTACHMENT
                },
                format,
                width: size.width.max(1),
                height: size.height.max(1),
                present_mode: narwhal_host::render::PRESENT_MODE,
                desired_maximum_frame_latency: 2,
                alpha_mode: caps.alpha_modes[0],
                // The viewport draws through an sRGB view of the surface (linear light,
                // hardware encoding) where the adapter allows one; the chrome draws
                // through the plain view.
                view_formats: srgb_view.into_iter().collect(),
                color_space: wgpu::SurfaceColorSpace::Auto,
            };
            surface.configure(&dev.device, &config);
            // Composed text (CJK, dead keys) arrives as Ime::Commit.
            window.set_ime_allowed(true);
            // System file choosers are parented to this window (X11 or Wayland), so the
            // desktop gives the keyboard back to it when one closes.
            {
                use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
                let w = window.window_handle().map(|h| h.as_raw()).ok();
                let d = window.display_handle().map(|h| h.as_raw()).ok();
                // Wayland only: there the compositor returns the focus to a parented
                // chooser's parent. On X11 the window takes the focus back itself
                // (`take_x11_focus`); MEASURED on a WM-less X screen, a parented KDE
                // chooser took the focus with it when it closed after that.
                let wayland = matches!(
                    w,
                    Some(winit::raw_window_handle::RawWindowHandle::Wayland(_))
                );
                narwhal_host::app::set_dialog_parent(w.filter(|_| wayland).map(|w| (w, d)));
            }
            // HiDPI (bug #161): the window's scale factor scales markers, dashes and
            // line widths (and the chrome layout); `WindowEvent::ScaleFactorChanged` keeps it current.
            self.app.hud.chrome_state.scale = window.scale_factor();
            self.app.resize(config.width, config.height);
            let mut overlay = match narwhal_host::ui::Overlay::new(&dev, format) {
                Ok(o) => o,
                Err(e) => {
                    self.error = Some(e);
                    el.exit();
                    return;
                }
            };
            overlay.register_icons(&dev, &mut self.app.hud);
            // Scripted events (smoke checks) after the first layout, like the headless path.
            let _ = overlay.list(&mut self.app.hud, config.width, config.height);
            for e in std::mem::take(&mut self.events) {
                replay(&mut self.app, std::slice::from_ref(&e));
                let _ = overlay.list(&mut self.app.hud, config.width, config.height);
            }
            let mut renderer = Renderer::new(&dev, srgb_view.unwrap_or(format));
            renderer.mode = self.app.mode;
            self.app.scene.upload(&dev, &mut renderer);
            let builder = if self.app.scene.background_builds {
                match narwhal_host::render::BuildWorker::spawn(&dev) {
                    Ok(w) => Some(w),
                    Err(e) => {
                        // Never silently: built on this thread instead.
                        eprintln!("narwhal-host: {e}; uploads build on the event loop");
                        self.app.scene.background_builds = false;
                        None
                    }
                }
            } else {
                None
            };
            let depth = depth_view(&dev, config.width, config.height);
            // SystemInfo (#1612) names the adapter this window draws with.
            self.app.gpu_adapter = Some(format!(
                "{} ({:?})",
                dev.adapter_info.name, dev.adapter_info.backend
            ));
            self.live = Some(Live {
                window,
                surface,
                config,
                gpu: dev,
                renderer,
                overlay,
                depth,
                cache: copy_in.then(narwhal_host::SceneCache::default),
                builder,
                upload_pending: false,
            });
        }

        fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
            self.handle(el, id, event);
            // Exit/Close (typed, menu or the close button) once nothing unsaved is lost.
            // Shut down at once, so nothing finishing after the approval is applied.
            if self.app.exit_approved() {
                for e in self.app.shutdown() {
                    eprintln!("narwhal-host: {e}");
                }
                el.exit();
            }
        }
    }

    impl Win {
        fn handle(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
            let _t = narwhal_host::perf::span(match &event {
                WindowEvent::CursorMoved { .. } => "motion",
                WindowEvent::MouseInput { .. } => "button",
                WindowEvent::MouseWheel { .. } | WindowEvent::KeyboardInput { .. } => "ev",
                WindowEvent::RedrawRequested => "rr",
                _ => "win",
            });
            if let Some(c) = self.app.file_event(&event) {
                self.apply(c);
                return;
            }
            match event {
                // Vetoed (the window stays) while unsaved changes wait for an answer.
                WindowEvent::CloseRequested => {
                    let c = self.app.request_exit();
                    self.apply(c);
                }
                WindowEvent::Resized(size) => {
                    if let Some(live) = &mut self.live {
                        // Startup diagnostics (the welcome logs the runtime's geometry too).
                        eprintln!(
                            "[narwhal-host] window {}x{} maximized={}",
                            size.width,
                            size.height,
                            live.window.is_maximized()
                        );
                        live.config.width = size.width.max(1);
                        live.config.height = size.height.max(1);
                        live.surface.configure(&live.gpu.device, &live.config);
                        live.depth = depth_view(&live.gpu, live.config.width, live.config.height);
                        self.app.resize(live.config.width, live.config.height);
                        live.window.request_redraw();
                    }
                }
                WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                    // HiDPI (bug #161): the window moved to a differently scaled
                    // monitor or the scale changed; marker/dash/line sizes follow.
                    self.app.hud.chrome_state.scale = scale_factor;
                    if let Some(live) = &mut self.live {
                        // Today's interface scale follows the physical window size.
                        self.app.resize(live.config.width, live.config.height);
                        live.window.request_redraw();
                    }
                }
                WindowEvent::ModifiersChanged(m) => {
                    self.mods = m.state();
                    keys::log(|| format!("modifiers {:?}", self.mods));
                    let alt = self.mods.alt_key();
                    if alt != self.app.alt {
                        self.app.gumball_alt(alt, std::time::Instant::now());
                    }
                    self.app.alt = alt;
                    self.app.shift = self.mods.shift_key();
                }
                // A synthetic press is winit's report of a key already held when the window
                // gained focus (MEASURED mouse_qa open_fixture: the Enter that closed the
                // Open chooser arrived so and repeated Open); it is not typed.
                WindowEvent::KeyboardInput {
                    event,
                    is_synthetic,
                    ..
                } => {
                    let p = narwhal_host::keys::Press {
                        logical: event.logical_key.clone(),
                        physical: event.physical_key,
                        text: event.text.as_ref().map(|t| t.to_string()),
                        mods: self.mods,
                        repeat: event.repeat,
                        preedit: self.preedit,
                    };
                    // A synthetic press is winit's report of a key already held when the
                    // window gained focus (MEASURED mouse_qa open_fixture: the Enter that
                    // closed the Open chooser arrived so and repeated Open); not typed.
                    if is_synthetic || !event.state.is_pressed() {
                        let what = if is_synthetic {
                            "synthetic (dropped)"
                        } else {
                            "release"
                        };
                        keys::log(|| keys::describe(&p, what, &self.app.key_focus_name()));
                        return;
                    }
                    if keys::route_key(&p.logical, None).0 == narwhal_ui_core::routing::Key::Ret {
                        self.present_without_completions();
                    }
                    let focus = keys::logging().then(|| self.app.key_focus_name());
                    let (c, handler) = keys::press(&mut self.app, &p);
                    keys::log(|| keys::describe(&p, &handler, focus.as_deref().unwrap_or("")));
                    self.apply(c);
                }
                WindowEvent::CursorLeft { .. } => {
                    let c = self.app.cursor_left();
                    self.apply(c);
                }
                WindowEvent::CursorMoved { position, .. } => {
                    self.cursor = (position.x, position.y);
                    for (b, dx, dy) in self.buttons.motion(position.x, position.y) {
                        let mods = self.mods();
                        let c = self.app.nav_drag(b, dx, dy, mods);
                        self.apply(c);
                    }
                    let c = self.app.cursor(position.x, position.y);
                    self.apply(c);
                    if let Some(live) = &self.live {
                        // MEASURED ui.py `_wanted_pick_cursor`: CROSSHAIR while a point
                        // is wanted over a viewport.
                        // RT-04: resize shapes over / while dragging a viewport divider.
                        use narwhal_host::app::PointerShape as P;
                        use winit::window::CursorIcon as C;
                        let shape = self.app.pointer_shape(position.x, position.y);
                        if let Some(shape) = self.shape.change(shape) {
                            live.window.set_cursor(match shape {
                                P::Crosshair => C::Crosshair,
                                P::ResizeColumns => C::ColResize,
                                P::ResizeRows => C::RowResize,
                                P::ResizeAll => C::Move,
                                P::Default => C::Default,
                            });
                        }
                    }
                }
                WindowEvent::MouseInput { state, button, .. } => {
                    if state == ElementState::Pressed {
                        self.focus_on_press();
                        let c = self.app.pointer_pressed();
                        self.apply(c);
                    }
                    self.mouse_input(button, state);
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    let (notches, line) = match delta {
                        MouseScrollDelta::LineDelta(_, y) => (y as f64, true),
                        MouseScrollDelta::PixelDelta(p) => (p.y / 40.0, false),
                    };
                    let now = self.now_ms();
                    let raw = notches;
                    let notches = self.wheel_pairs.notches(notches, line, now);
                    if notches == 0.0 && raw != 0.0 {
                        return;
                    }
                    // UI-06: a wheel over the category strip scrolls it, not the camera.
                    if notches != 0.0 {
                        let (x, y) = self.cursor;
                        let down = notches < 0.0;
                        let wheel = narwhal_host_chrome::Input::Wheel { x, y, down };
                        if let Some(c) = self.app.chrome_input(wheel) {
                            self.apply(c);
                            return;
                        }
                    }
                    // The docked panels' lists (Layers, Library, AI) scroll under the
                    // wheel before the camera zooms.
                    let (x, y) = self.cursor;
                    if let Some(c) = self.app.chrome_wheel(x, y, notches) {
                        self.apply(c);
                        return;
                    }
                    let mods = self.mods();
                    let c = self.app.wheel(x, y, notches, mods);
                    self.apply(c);
                    let c = self.app.cursor(x, y);
                    self.apply(c);
                }
                WindowEvent::Focused(true) => {
                    keys::log(|| "focused".into());
                    self.focused = true;
                }
                WindowEvent::Focused(false) => {
                    keys::log(|| "unfocused".into());
                    self.focused = false;
                    // Releases and modifier changes will not arrive while unfocused.
                    self.buttons.clear();
                    self.mods = ModifiersState::empty();
                    self.preedit = false;
                    let c = self.app.focus_lost();
                    self.apply(c);
                }
                WindowEvent::Ime(ime) => {
                    keys::log(|| format!("ime {ime:?}"));
                    match ime {
                        Ime::Preedit(text, _) => {
                            self.preedit = !text.is_empty();
                            let c = self.app.preedit(&text);
                            self.apply(c);
                        }
                        Ime::Commit(text) => {
                            self.preedit = false;
                            let c = self.app.commit_text(&text);
                            self.apply(c);
                        }
                        Ime::Enabled | Ime::Disabled => {
                            self.preedit = false;
                            let c = self.app.preedit("");
                            self.apply(c);
                        }
                    }
                }
                WindowEvent::RedrawRequested => {
                    self.redraw();
                    let settling = self.app.scene.exact_busy();
                    if let (Some(live), Some(o)) = (&self.live, &self.orbit) {
                        if settling && o.last.is_none() {
                            // Exact solids still tessellating: orbit what they show.
                            live.window.request_redraw();
                        }
                    }
                    if let Some(o) = self
                        .orbit
                        .as_mut()
                        .filter(|o| !settling || o.last.is_some())
                    {
                        let now = Instant::now();
                        if let Some(last) = o.last.replace(now) {
                            o.gaps.push(now - last);
                        }
                        if o.left == 0 {
                            println!("orbit {}", o.summary());
                            el.exit();
                            return;
                        }
                        o.left -= 1;
                        let c = self.app.nav_drag(
                            narwhal_host::buttons::Button::Right,
                            ORBIT_STEP_PX,
                            0.0,
                            0,
                        );
                        self.apply(c);
                    }
                    if let (Some(n), Some(live)) = (self.exit_after, &self.live) {
                        if self.presented >= n {
                            let c = &live.config;
                            println!(
                                "window frames={} size={}x{} format={:?} adapter={} ({:?}) viewport={}x{} objects={} prompt={:?} last={:?}",
                                self.presented,
                                c.width,
                                c.height,
                                c.format,
                                live.gpu.adapter_info.name,
                                live.gpu.adapter_info.backend,
                                self.app.scene.camera().width,
                                self.app.scene.camera().height,
                                self.app.scene.doc.objects.len(),
                                self.app.prompt(),
                                self.app.hud.cmd.transcript().last(),
                            );
                            el.exit();
                        } else {
                            live.window.request_redraw();
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub fn run(
        loaded: Loaded,
        args: Args,
        instance: narwhal_platform_host::instance::Receiver,
        file: Option<std::path::PathBuf>,
    ) -> Result<(), String> {
        let el = EventLoop::new().map_err(|e| e.to_string())?;
        let opened = loaded.2.clone();
        let mut app = super::make_app(loaded, args.mode, args.size.1);
        // The interface scale follows the window as in today's app (Automatic: 1.3 at
        // 2560 x 1348). Only the headless path set this, so a real window stayed at 1.0.
        app.hud.follow_interface_scale = true;
        app.dialogs = cfg!(feature = "dialogs");
        app.recent_store = Some(super::recent_store());
        if !args.bare {
            app.enable_chrome()?;
        } else {
            app.hud.view_gizmo_enabled = false;
        }
        app.refresh_recent_menu();
        if let (None, Some(f)) = (&opened, &args.file) {
            if narwhal_host::file_entry::classify(f) == Ok(narwhal_host::file_entry::Kind::Open) {
                app.recent_add(f);
            }
        }
        // RT-06: the failure stays visible on the command line; a frame-limited
        // (scripted) run also exits non-zero.
        let startup_failed = super::startup_file(&mut app, &args, opened).err();
        let version = std::env::var("NARWHAL3D_VERSION")
            .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string());
        match narwhal_host::automation::Automation::from_env(&version) {
            Some(Ok(link)) => app.automation = Some(link),
            Some(Err(e)) => eprintln!("narwhal automation: {e}"),
            None => {}
        }
        // A real session autosaves (frame-limited test runs do not) and runs the ordered
        // startup jobs (#1136): opens its file, or, opened without one, offers the newest
        // recovery file a crashed session left.
        if args.exit_after.is_none() {
            let settings = narwhal_host_document::autosave::AutosaveSettings::from_app();
            app.async_open = true;
            // Edits, Undo and view rescales tessellate exact solids on a worker thread.
            if let Err(e) = app.scene.tessellate_in_background() {
                eprintln!("narwhal: {e}");
            }
            // Uploads and display re-tessellations build on the display worker; a
            // Gumball move is drawn by the renderer (no upload per drag).
            app.scene.background_builds = true;
            app.scene.gpu_drag = true;
            app.queue_startup(narwhal_host::app::startup_jobs(file, &settings));
            app.autosave_settings = Some(settings);
            // D13: Save writes on a worker thread (today's save_queue.install).
            app.background_saves = true;
            // Heavy exact effects (Booleans, fillets, shells, extrusions, ...) compute on a
            // worker thread; the window keeps drawing.
            app.background_exact = true;
            match narwhal_host::prefs::path() {
                Ok(path) => app.load_prefs(path),
                Err(e) => eprintln!("narwhal-host: {e}"),
            }
        }
        app.clipboard = Box::new(SystemClipboard {
            system: arboard::Clipboard::new().ok(),
            memory: None,
        });
        // The Bug Report's prefilled issue page opens in the person's browser.
        app.url_opener = Some(open_url);
        let mut win = Win {
            app,
            live: None,
            mods: ModifiersState::empty(),
            cursor: (0.0, 0.0),
            buttons: Default::default(),
            wheel_pairs: Default::default(),
            preedit: false,
            ime_area: None,
            started: Instant::now(),
            error: None,
            exit_after: args.exit_after,
            orbit: args.orbit_frames.map(|left| OrbitRun {
                left,
                last: None,
                gaps: Vec::new(),
            }),
            shape: ShownShape::default(),
            size: args.size,
            size_given: args.size_given,
            presented: 0,
            events: args.events,
            instance,
            welcome: narwhal_host::app::WelcomeChannel::from_env(),
            refocus_until: None,
            focused: false,
        };
        el.run_app(&mut win).map_err(|e| e.to_string())?;
        // A clean exit through the one shutdown routine (#233): a running Save finished,
        // work in flight cancelled (bounded wait), preferences written, the recovery file
        // finished (deleted).
        for e in win.app.shutdown() {
            eprintln!("narwhal-host: {e}");
        }
        if let (Some(e), Some(_), None) = (&startup_failed, args.exit_after, &win.error) {
            return Err(e.clone());
        }
        win.error.map_or(Ok(()), Err)
    }
}

/// A direct start shows the startup window like today's app: hand over to the welcome
/// beside this host ([`narwhal_host::app::welcome_handover`]); it starts us again with
/// its request channel. Returns only when there is nothing to hand over to.
fn start_through_welcome() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let Ok(host) = std::env::current_exe() else {
        return;
    };
    let Some((welcome, arguments)) = narwhal_host::app::welcome_handover(
        &args,
        std::env::var_os("NARWHAL3D_WELCOME_REQUEST").is_some(),
        std::env::var_os(narwhal_host::app::NO_WELCOME_ENV).is_some_and(|v| !v.is_empty()),
        &host,
    ) else {
        return;
    };
    let mut command = std::process::Command::new(&welcome);
    command.args(&arguments);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let error = command.exec();
        eprintln!(
            "narwhal-host: could not start the welcome {}: {error}; starting directly",
            welcome.display()
        );
    }
    #[cfg(not(unix))]
    match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(2)),
        Err(error) => eprintln!(
            "narwhal-host: could not start the welcome {}: {error}; starting directly",
            welcome.display()
        ),
    }
}

fn main() {
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(narwhal_host::build_features::FLAG))
    {
        println!("{}", narwhal_host::build_features::MARKER);
        return;
    }
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(narwhal_host::supervised::WORKER_ARG))
    {
        narwhal_host::supervised::serve();
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--preflight")) {
        // The launcher's native-component check: no window, no document.
        match narwhal_host::preflight::run() {
            Ok(()) => {
                println!("{}", narwhal_host::preflight::PASSED);
                std::process::exit(0)
            }
            Err(e) => {
                eprintln!(
                    "[narwhal3d] Cannot start: {e}. Install/build matching native components; no fallback UI was launched."
                );
                std::process::exit(2)
            }
        }
    }
    let started = Instant::now();
    start_through_welcome();
    let result = parse().and_then(|args| {
        if let Some(path) = &args.fixture {
            return document::write_fixture(path);
        }
        if args.headless {
            headless(args, started)
        } else {
            {
                let (role, _) =
                    narwhal_platform_host::instance::claim_first(&instance_directories()?)
                        .map_err(|e| format!("Single instance: {e}"))?;
                match role {
                    narwhal_platform_host::instance::Role::Secondary(sender) => {
                        let path = args
                            .file
                            .as_ref()
                            .map(|p| std::path::absolute(p).map_err(|e| e.to_string()))
                            .transpose()?;
                        sender
                            .forward(path.as_deref(), std::time::Duration::from_secs(10))
                            .map_err(|e| format!("Single instance: {e}"))
                    }
                    narwhal_platform_host::instance::Role::Primary(receiver) => {
                        // #1136: a real session opens its file as an ordered startup
                        // job through the load executor (the window draws meanwhile);
                        // frame-limited runs keep reading it before the first frame.
                        let mut args = args;
                        let file = if args.exit_after.is_none() {
                            args.file.take()
                        } else {
                            None
                        };
                        let loaded = load(&args)?;
                        window::run(loaded, args, receiver, file)
                    }
                }
            }
        }
    });
    if let Err(e) = result {
        eprintln!("narwhal-host: {e}");
        std::process::exit(1);
    }
}

/// `<data dir>/recent.json`, the recent-files store today's app and the welcome window
/// share (file_commands._data_dir: `$NARWHAL3D_DATA_DIR`, else ~/.local/share/narwhal3d).
fn recent_store() -> PathBuf {
    let dir = std::env::var_os("NARWHAL3D_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(".local").join("share").join("narwhal3d")
        });
    dir.join("recent.json")
}

/// Private per-user application data on both platforms. Override is useful for
/// isolated sessions/tests, not a shared public temporary folder.
fn instance_directory() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("NARWHAL_HOST_INSTANCE_DIR") {
        return Ok(path.into());
    }
    narwhal_platform_host::Os::current()
        .and_then(|os| os.data_dir("narwhal3d", |key| std::env::var(key).ok()))
        .map(|p| p.join("native-instance"))
        .map_err(|e| e.to_string())
}

/// Where the single-instance mailbox may live, in order: the private data folder,
/// then (when that is unusable, see `instance::claim_first`) the per-user runtime
/// folder -- `$XDG_RUNTIME_DIR` (0700, per user) on Linux, the per-user temporary
/// folder on Windows. Never a shared public temporary folder.
fn instance_directories() -> Result<Vec<PathBuf>, String> {
    let mut list = vec![instance_directory()?];
    if std::env::var_os("NARWHAL_HOST_INSTANCE_DIR").is_none() {
        let runtime = if cfg!(windows) {
            Some(std::env::temp_dir())
        } else {
            std::env::var_os("XDG_RUNTIME_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        if let Some(r) = runtime {
            list.push(r.join("narwhal3d").join("native-instance"));
        }
    }
    Ok(list)
}

/// Opens `url` in the default browser (detached); false if it could not start.
fn open_url(url: &str) -> bool {
    let mut c = if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", ""]).arg(url);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

#[cfg(test)]
mod orbit_tests {
    use super::*;
    use narwhal_host::app::PointerShape as P;

    /// The window is given a pointer shape once per change, not once per motion.
    #[test]
    fn the_pointer_shape_is_set_only_when_it_changes() {
        let mut shown = ShownShape::default();
        assert_eq!(
            shown.change(P::Default),
            Some(P::Default),
            "the first is set"
        );
        for _ in 0..100 {
            assert_eq!(
                shown.change(P::Default),
                None,
                "an unchanged shape is set again"
            );
        }
        assert_eq!(shown.change(P::Crosshair), Some(P::Crosshair));
        assert_eq!(shown.change(P::Crosshair), None);
        assert_eq!(shown.change(P::Default), Some(P::Default));
    }

    #[test]
    fn orbit_frames_is_parsed_and_summarised() {
        let a = parse_from(["--orbit-frames", "300"].map(std::ffi::OsString::from)).unwrap();
        assert_eq!(a.orbit_frames, Some(300));
        assert!(parse_from(["--orbit-frames", "x"].map(std::ffi::OsString::from)).is_err());
        let ms = std::time::Duration::from_millis;
        let run = OrbitRun {
            left: 0,
            last: None,
            gaps: (0..ORBIT_WARMUP as u64 + 100)
                .map(|k| ms(k % 100 + 1))
                .collect(),
        };
        let s = run.summary();
        assert!(s.starts_with("frames=100 "), "{s}");
        assert!(s.contains("max=100.00ms"), "{s}");
    }
}

#[cfg(test)]
mod file_entry_tests {
    use super::*;
    fn args(path: &std::path::Path) -> Args {
        parse_from([path.as_os_str().to_os_string()]).unwrap()
    }
    #[test]
    fn b6_cli_spaces_unicode_and_missing_file_stays_open_empty() {
        let directory = std::env::temp_dir().join(format!("nw-cli-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("圆 柱 é.3dm");
        document::write_fixture(&path).unwrap();
        let app = make_app_inner(load(&args(&path)).unwrap(), Mode::Shaded, 400);
        assert!(!app.scene.doc.objects.is_empty());
        // MEASURED file_commands.OpenCmd._open: a .3dm opens as a new Untitled model.
        assert_eq!(app.history.authority.as_ref().unwrap().doc.path(), None);
        assert_eq!(
            app.history.authority.as_ref().unwrap().suggested,
            Some(path.with_extension("narwhal"))
        );
        let missing = directory.join("not here.3dm");
        let app = make_app_inner(load(&args(&missing)).unwrap(), Mode::Shaded, 400);
        assert!(app.scene.doc.objects.is_empty());
        assert!(app.hud.cmd.transcript().last().unwrap().contains("Open:"));
        std::fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn b6_cli_preserves_native_path_and_options() {
        let path = PathBuf::from("a space/曲面.3dm");
        let a = parse_from([
            "--size".into(),
            "640x400".into(),
            path.as_os_str().to_os_string(),
        ])
        .unwrap();
        assert_eq!(a.file, Some(path));
        assert_eq!(a.size, (640, 400));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let path = PathBuf::from(std::ffi::OsString::from_vec(vec![b'/', 255, b'x']));
            assert_eq!(args(&path).file, Some(path));
        }
    }
}
