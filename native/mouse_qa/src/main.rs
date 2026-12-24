//! mouse-qa: drive a running app with REAL X input events (XTEST) and watch the screen.
//!
//! Only for hidden test displays (`DISPLAY=$(nw-hidden-display)`); it refuses to run
//! when DISPLAY is unset so it can never be pointed at a desktop by accident unless
//! the caller exports one explicitly.
//!
//! Usage: `mouse-qa <script>` or `mouse-qa -` (stdin). One command per line:
//!
//! ```text
//! move X Y                     pointer to absolute root position
//! down B | up B | click B      button 1=left 2=middle 3=right 4/5=wheel
//! dclick B                     double click
//! drag B X1 Y1 X2 Y2 [STEPS] [MS]   press, move in STEPS steps MS apart, release
//! press B X Y / moveto X Y [STEPS] [MS] / release B   split drag for mid-drag keys
//! key COMBO                    e.g. Escape, Return, ctrl+z, ctrl+shift+z, F10, Delete
//! keydown NAME / keyup NAME    hold a modifier across clicks (shift, ctrl, alt)
//! type TEXT                    types the rest of the line literally
//! wheel up|down N [X Y]        N wheel notches (at X Y if given)
//! sleep MS
//! shot PATH.png [X Y W H]      screenshot (root or region)
//! mark                         remember the current frame
//! waitchange MS                ms until the screen differs from the mark (or TIMEOUT)
//! settle MS                    ms until two frames 120 ms apart are identical
//! window TITLE                pick the app window (required on Xwayland); coords become window-relative
//! resize W H                 move the picked window to 0,0 and resize it (no WM on the hidden display)
//! alive PID                    print the process state (GONE when it crashed)
//! windows [all]                list viewable (or all) windows
//! anchors FILE               load `name x y [w h]` lines; use @name or @name:fx:fy as coordinates
//! out DIR / step NAME / snap NAME   scenario steps: settle then save DIR/NAME.png with timings
//! applog FILE                save the lines FILE gains between snaps as <out>/<snap>.log
//! echo TEXT                    print a label
//! expectpixel X Y RRGGBB TOL   fail unless that pixel is within TOL per channel
//! expectcolor X Y W H RRGGBB TOL MINPCT   fail unless >= MINPCT % of the region is that colour
//! goldens DIR                  directory of golden region PNGs
//! golden NAME X Y W H FUZZ MAXPCT   fail when > MAXPCT % of the region differs from DIR/NAME.png
//!                              by more than FUZZ (QA_UPDATE_GOLDENS=1 rewrites the golden)
//! expectlog MS TEXT            fail unless the applog file contains TEXT within MS
//! ```
//!
//! Output lines start with `RESULT` for anything measured so logs are greppable.

mod check;

#[cfg(target_os = "linux")]
mod imp {
    use super::check;
    use std::collections::HashMap;
    use std::io::Read;
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{self, ConnectionExt as _, ImageFormat};
    use x11rb::protocol::xtest::ConnectionExt as _;
    use x11rb::rust_connection::RustConnection;

    const MOTION: u8 = 6;
    const BPRESS: u8 = 4;
    const BRELEASE: u8 = 5;
    const KPRESS: u8 = 2;
    const KRELEASE: u8 = 3;

    pub struct Driver {
        c: RustConnection,
        root: u32,
        w: u16,
        h: u16,
        keymap: HashMap<u32, (u8, bool)>,
        mark: Option<u64>,
        /// Target window (Xwayland cannot GetImage the root): grabs read it and
        /// pointer coordinates are relative to its origin.
        win: u32,
        ox: i32,
        oy: i32,
        /// Named rectangles (x y w h, window-relative) so one scenario runs on apps
        /// with different layouts: `@name` is the centre, `@name:fx:fy` a fraction.
        anchors: HashMap<String, [i32; 4]>,
        goldens: String,
        out: String,
        step_t: Option<Instant>,
        /// App log followed per snap: the lines it gained are saved beside the shot.
        applog: Option<(String, u64)>,
    }

    fn keysym(name: &str) -> Option<u32> {
        let n = name.to_ascii_lowercase();
        let s = match n.as_str() {
            "escape" | "esc" => 0xff1b,
            "return" | "enter" => 0xff0d,
            "tab" => 0xff09,
            "backspace" => 0xff08,
            "delete" | "del" => 0xffff,
            "space" => 0x20,
            "shift" => 0xffe1,
            "ctrl" | "control" => 0xffe3,
            "alt" => 0xffe9,
            "super" => 0xffeb,
            "left" => 0xff51,
            "up" => 0xff52,
            "right" => 0xff53,
            "down" => 0xff54,
            "home" => 0xff50,
            "end" => 0xff57,
            "pageup" => 0xff55,
            "pagedown" => 0xff56,
            _ => {
                if let Some(num) = n.strip_prefix('f').and_then(|d| d.parse::<u32>().ok()) {
                    if (1..=12).contains(&num) {
                        return Some(0xffbe + num - 1);
                    }
                }
                let mut ch = name.chars();
                match (ch.next(), ch.next()) {
                    (Some(c), None) if c.is_ascii() => c as u32,
                    _ => return None,
                }
            }
        };
        Some(s)
    }

    impl Driver {
        pub fn new() -> Result<Self, String> {
            if std::env::var_os("DISPLAY").is_none() {
                return Err("DISPLAY unset: export DISPLAY=$(nw-hidden-display)".into());
            }
            let (c, screen) = x11rb::connect(None).map_err(|e| e.to_string())?;
            let s = &c.setup().roots[screen];
            let (root, w, h) = (s.root, s.width_in_pixels, s.height_in_pixels);
            let min = c.setup().min_keycode;
            let max = c.setup().max_keycode;
            let map = c
                .get_keyboard_mapping(min, max - min + 1)
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())?;
            let per = map.keysyms_per_keycode as usize;
            let mut keymap = HashMap::new();
            for (i, syms) in map.keysyms.chunks(per).enumerate() {
                let code = min + i as u8;
                if let Some(&s0) = syms.first() {
                    if s0 != 0 {
                        keymap.entry(s0).or_insert((code, false));
                    }
                }
                if let Some(&s1) = syms.get(1) {
                    if s1 != 0 {
                        keymap.entry(s1).or_insert((code, true));
                    }
                }
            }
            c.xtest_get_version(2, 2)
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| format!("XTEST unavailable: {e}"))?;
            Ok(Self {
                c,
                root,
                w,
                h,
                keymap,
                mark: None,
                win: root,
                ox: 0,
                oy: 0,
                anchors: HashMap::new(),
                goldens: String::new(),
                out: ".".into(),
                step_t: None,
                applog: None,
            })
        }

        fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) {
            let _ = self.c.xtest_fake_input(kind, detail, 0, self.root, x, y, 0);
            let _ = self.c.flush();
        }
        fn sync(&self) {
            let _ = self.c.get_input_focus().map(|c| c.reply());
        }
        pub fn move_to(&self, x: i32, y: i32) {
            self.fake(MOTION, 0, (x + self.ox) as i16, (y + self.oy) as i16);
        }
        fn pointer(&self) -> (i32, i32) {
            self.c
                .query_pointer(self.root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| (r.root_x as i32 - self.ox, r.root_y as i32 - self.oy))
                .unwrap_or((0, 0))
        }
        fn button(&self, b: u8, down: bool) {
            self.fake(if down { BPRESS } else { BRELEASE }, b, 0, 0);
        }
        fn code(&self, name: &str) -> Result<(u8, bool), String> {
            let s = keysym(name).ok_or_else(|| format!("unknown key {name}"))?;
            let lower = if (0x41..=0x5a).contains(&s) {
                s + 0x20
            } else {
                s
            };
            if let Some(&(c, sh)) = self.keymap.get(&s) {
                return Ok((c, sh));
            }
            self.keymap
                .get(&lower)
                .map(|&(c, _)| (c, s != lower))
                .ok_or_else(|| format!("no keycode for {name}"))
        }
        fn key_raw(&self, code: u8, down: bool) {
            self.fake(if down { KPRESS } else { KRELEASE }, code, 0, 0);
        }
        fn combo(&self, combo: &str) -> Result<(), String> {
            let parts: Vec<&str> = combo.split('+').filter(|p| !p.is_empty()).collect();
            let mut codes = Vec::new();
            for p in &parts {
                let (c, sh) = self.code(p)?;
                if sh {
                    codes.push(self.code("shift")?.0);
                }
                codes.push(c);
            }
            for &c in &codes {
                self.key_raw(c, true);
                std::thread::sleep(Duration::from_millis(8));
            }
            for &c in codes.iter().rev() {
                self.key_raw(c, false);
                std::thread::sleep(Duration::from_millis(8));
            }
            Ok(())
        }
        /// Window-relative pixels (BGRX). Xwayland cannot read the root, so this
        /// composites every viewable top-level in stacking order: popups, menus and
        /// dialogs that are separate windows appear exactly as a user sees them.
        fn grab(&self, x: i16, y: i16, w: u16, h: u16) -> Result<Vec<u8>, String> {
            let (cw, ch) = (w as i32, h as i32);
            let (gx, gy) = (x as i32 + self.ox, y as i32 + self.oy);
            let mut canvas = vec![0u8; (cw * ch * 4) as usize];
            let tree = self
                .c
                .query_tree(self.root)
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())?;
            for wnd in tree.children {
                let Some(attr) = self
                    .c
                    .get_window_attributes(wnd)
                    .ok()
                    .and_then(|c| c.reply().ok())
                else {
                    continue;
                };
                if attr.map_state != xproto::MapState::VIEWABLE
                    || attr.class == xproto::WindowClass::INPUT_ONLY
                {
                    continue;
                }
                let Some(g) = self.c.get_geometry(wnd).ok().and_then(|c| c.reply().ok()) else {
                    continue;
                };
                if g.width <= 1
                    || g.height <= 1
                    || (g.width as u32 * g.height as u32) >= 2560 * 1440
                {
                    continue;
                }
                let Some(t) = self
                    .c
                    .translate_coordinates(wnd, self.root, 0, 0)
                    .ok()
                    .and_then(|c| c.reply().ok())
                else {
                    continue;
                };
                let (wx, wy) = (t.dst_x as i32, t.dst_y as i32);
                let x0 = gx.max(wx);
                let y0 = gy.max(wy);
                let x1 = (gx + cw).min(wx + g.width as i32);
                let y1 = (gy + ch).min(wy + g.height as i32);
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let Some(img) = self
                    .c
                    .get_image(
                        ImageFormat::Z_PIXMAP,
                        wnd,
                        (x0 - wx) as i16,
                        (y0 - wy) as i16,
                        (x1 - x0) as u16,
                        (y1 - y0) as u16,
                        !0,
                    )
                    .ok()
                    .and_then(|c| c.reply().ok())
                else {
                    continue;
                };
                if img.depth < 24 {
                    continue;
                }
                let iw = (x1 - x0) as usize;
                for row in 0..(y1 - y0) as usize {
                    let src = &img.data[row * iw * 4..(row + 1) * iw * 4];
                    let dy = (y0 - gy) as usize + row;
                    let d0 = (dy * cw as usize + (x0 - gx) as usize) * 4;
                    canvas[d0..d0 + iw * 4].copy_from_slice(src);
                }
            }
            Ok(canvas)
        }
        fn hash(&self) -> u64 {
            let d = self.grab(0, 0, self.w, self.h).unwrap_or_default();
            // FNV-1a over every 7th byte: fast and sensitive enough for UI change.
            let mut h: u64 = 0xcbf29ce484222325;
            for b in d.iter().step_by(7) {
                h ^= *b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            h
        }
        /// A window-relative region as RGB.
        fn region_rgb(&self, x: i32, y: i32, w: i32, h: i32) -> Result<Vec<u8>, String> {
            if w <= 0 || h <= 0 {
                return Err(format!("empty region {w}x{h}"));
            }
            let d = self.grab(x as i16, y as i16, w as u16, h as u16)?;
            Ok(d.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect())
        }
        fn shot(&self, path: &str, x: i16, y: i16, w: u16, h: u16) -> Result<(), String> {
            let d = self.grab(x, y, w, h)?;
            let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
            for px in d.chunks_exact(4) {
                rgb.extend_from_slice(&[px[2], px[1], px[0]]);
            }
            let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
            let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w as u32, h as u32);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut wr = enc.write_header().map_err(|e| e.to_string())?;
            wr.write_image_data(&rgb).map_err(|e| e.to_string())
        }

        /// Select the largest viewable window whose WM_NAME contains `name`.
        fn pick_window(&mut self, name: &str) -> Result<(), String> {
            let mut best: Option<(u32, u32)> = None;
            let mut stack = vec![self.root];
            while let Some(wnd) = stack.pop() {
                let Ok(tree) = self.c.query_tree(wnd).map_err(|e| e.to_string())?.reply() else {
                    continue;
                };
                for ch in tree.children {
                    stack.push(ch);
                    let title = self
                        .c
                        .get_property(
                            false,
                            ch,
                            xproto::AtomEnum::WM_NAME,
                            xproto::AtomEnum::ANY,
                            0,
                            256,
                        )
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .map(|r| String::from_utf8_lossy(&r.value).into_owned())
                        .unwrap_or_default();
                    if !title.contains(name) {
                        continue;
                    }
                    let Some(attr) = self
                        .c
                        .get_window_attributes(ch)
                        .ok()
                        .and_then(|c| c.reply().ok())
                    else {
                        continue;
                    };
                    if attr.map_state != xproto::MapState::VIEWABLE {
                        continue;
                    }
                    let Some(g) = self.c.get_geometry(ch).ok().and_then(|c| c.reply().ok()) else {
                        continue;
                    };
                    let area = g.width as u32 * g.height as u32;
                    if best.map_or(true, |b| area > b.1) {
                        best = Some((ch, area));
                    }
                }
            }
            let (wnd, _) = best.ok_or_else(|| format!("no viewable window titled *{name}*"))?;
            let g = self
                .c
                .get_geometry(wnd)
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())?;
            let t = self
                .c
                .translate_coordinates(wnd, self.root, 0, 0)
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())?;
            self.win = wnd;
            self.w = g.width;
            self.h = g.height;
            self.ox = t.dst_x as i32;
            self.oy = t.dst_y as i32;
            // No window manager on a rootful QA screen: give the app keyboard focus ourselves.
            let _ =
                self.c
                    .set_input_focus(xproto::InputFocus::POINTER_ROOT, wnd, x11rb::CURRENT_TIME);
            println!(
                "WINDOW 0x{wnd:x} {}x{} at {},{}",
                g.width, g.height, self.ox, self.oy
            );
            Ok(())
        }

        fn expand(&self, line: &str) -> Result<String, String> {
            if line.starts_with("type ") || line.starts_with("echo ") || line.starts_with('#') {
                return Ok(line.to_string());
            }
            let mut out = Vec::new();
            for tok in line.split_whitespace() {
                let Some(spec) = tok.strip_prefix('@') else {
                    out.push(tok.to_string());
                    continue;
                };
                let mut it = spec.split(':');
                let name = it.next().unwrap_or_default();
                let r = self
                    .anchors
                    .get(name)
                    .ok_or_else(|| format!("unknown anchor @{name}"))?;
                let fx: f64 = it.next().map(|v| v.parse().unwrap_or(0.5)).unwrap_or(0.5);
                let fy: f64 = it.next().map(|v| v.parse().unwrap_or(0.5)).unwrap_or(0.5);
                out.push(format!(
                    "{} {}",
                    r[0] + (r[2] as f64 * fx) as i32,
                    r[1] + (r[3] as f64 * fy) as i32
                ));
            }
            Ok(out.join(" "))
        }

        pub fn run_line(&mut self, line: &str) -> Result<(), String> {
            let line = self.expand(line.trim())?;
            let line = line.as_str();
            if line.is_empty() || line.starts_with('#') {
                return Ok(());
            }
            let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
            let a: Vec<&str> = rest.split_whitespace().collect();
            let n = |i: usize| -> Result<i32, String> {
                a.get(i)
                    .ok_or_else(|| format!("{cmd}: missing arg {i}"))?
                    .parse::<i32>()
                    .map_err(|e| format!("{cmd}: {e}"))
            };
            let opt = |i: usize, d: i32| a.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
            match cmd {
                "move" => self.move_to(n(0)?, n(1)?),
                "down" => self.button(n(0)? as u8, true),
                "up" => self.button(n(0)? as u8, false),
                "click" => {
                    self.button(n(0)? as u8, true);
                    std::thread::sleep(Duration::from_millis(40));
                    self.button(n(0)? as u8, false);
                }
                "dclick" => {
                    for _ in 0..2 {
                        self.button(n(0)? as u8, true);
                        std::thread::sleep(Duration::from_millis(30));
                        self.button(n(0)? as u8, false);
                        std::thread::sleep(Duration::from_millis(60));
                    }
                }
                "press" => {
                    self.move_to(n(1)?, n(2)?);
                    std::thread::sleep(Duration::from_millis(30));
                    self.button(n(0)? as u8, true);
                }
                "release" => self.button(n(0)? as u8, false),
                "moveto" | "drag" => {
                    let (b, base) = if cmd == "drag" {
                        (n(0)? as u8, 1)
                    } else {
                        (0, 0)
                    };
                    let (x0, y0, x1, y1) = if cmd == "drag" {
                        (n(base)?, n(base + 1)?, n(base + 2)?, n(base + 3)?)
                    } else {
                        let p = self.pointer();
                        (p.0, p.1, n(0)?, n(1)?)
                    };
                    let steps = opt(base + if cmd == "drag" { 4 } else { 2 }, 20).max(1);
                    let ms = opt(base + if cmd == "drag" { 5 } else { 3 }, 16).max(0) as u64;
                    if cmd == "drag" {
                        self.move_to(x0, y0);
                        std::thread::sleep(Duration::from_millis(40));
                        self.button(b, true);
                        std::thread::sleep(Duration::from_millis(40));
                    }
                    let mut worst = Duration::ZERO;
                    for i in 1..=steps {
                        let x = x0 + (x1 - x0) * i / steps;
                        let y = y0 + (y1 - y0) * i / steps;
                        let t = Instant::now();
                        self.move_to(x, y);
                        self.sync();
                        worst = worst.max(t.elapsed());
                        std::thread::sleep(Duration::from_millis(ms));
                    }
                    if cmd == "drag" {
                        std::thread::sleep(Duration::from_millis(40));
                        self.button(b, false);
                    }
                    let _ = worst;
                }
                "key" => self.combo(a.first().ok_or("key: missing")?)?,
                "keydown" | "keyup" => {
                    let (c, _) = self.code(a.first().ok_or("key: missing")?)?;
                    self.key_raw(c, cmd == "keydown");
                }
                "type" => {
                    for ch in rest.chars() {
                        let s = if ch == ' ' {
                            "space".to_string()
                        } else {
                            ch.to_string()
                        };
                        self.combo(&s)?;
                        std::thread::sleep(Duration::from_millis(12));
                    }
                }
                "wheel" => {
                    if a.len() >= 4 {
                        self.move_to(n(2)?, n(3)?);
                        std::thread::sleep(Duration::from_millis(30));
                    }
                    let b = if a.first() == Some(&"up") { 4 } else { 5 };
                    for _ in 0..n(1)? {
                        self.button(b, true);
                        self.button(b, false);
                        std::thread::sleep(Duration::from_millis(30));
                    }
                }
                "sleep" => std::thread::sleep(Duration::from_millis(n(0)? as u64)),
                "shot" => {
                    let p = a.first().ok_or("shot: missing path")?;
                    if a.len() >= 5 {
                        self.shot(p, n(1)? as i16, n(2)? as i16, n(3)? as u16, n(4)? as u16)?;
                    } else {
                        self.shot(p, 0, 0, self.w, self.h)?;
                    }
                    println!("SHOT {p}");
                }
                "mark" => {
                    self.sync();
                    self.mark = Some(self.hash());
                }
                "waitchange" => {
                    let limit = Duration::from_millis(n(0)? as u64);
                    let base = self.mark.ok_or("waitchange without mark")?;
                    let t = Instant::now();
                    loop {
                        if self.hash() != base {
                            println!("RESULT waitchange {} ms", t.elapsed().as_millis());
                            break;
                        }
                        if t.elapsed() > limit {
                            println!("RESULT waitchange TIMEOUT {} ms", limit.as_millis());
                            break;
                        }
                    }
                }
                "settle" => {
                    let limit = Duration::from_millis(n(0)? as u64);
                    let t = Instant::now();
                    let mut prev = self.hash();
                    loop {
                        std::thread::sleep(Duration::from_millis(120));
                        let h = self.hash();
                        if h == prev {
                            println!("RESULT settle {} ms", t.elapsed().as_millis());
                            break;
                        }
                        prev = h;
                        if t.elapsed() > limit {
                            println!(
                                "RESULT settle TIMEOUT (still changing) {} ms",
                                limit.as_millis()
                            );
                            break;
                        }
                    }
                }
                "window" => self.pick_window(rest.trim())?,
                "rmove" => self.fake(MOTION, 1, n(0)? as i16, n(1)? as i16),
                "pointer" => {
                    let p = self.pointer();
                    println!("RESULT pointer {} {}", p.0, p.1);
                }
                "windows" => {
                    let mut stack = vec![(self.root, 0)];
                    while let Some((wnd, depth)) = stack.pop() {
                        let Ok(tree) = self.c.query_tree(wnd).map_err(|e| e.to_string())?.reply()
                        else {
                            continue;
                        };
                        for ch in tree.children {
                            stack.push((ch, depth + 1));
                            let Some(attr) = self
                                .c
                                .get_window_attributes(ch)
                                .ok()
                                .and_then(|c| c.reply().ok())
                            else {
                                continue;
                            };
                            let all = a.first() == Some(&"all");
                            if !all && attr.map_state != xproto::MapState::VIEWABLE {
                                continue;
                            }
                            let title = self
                                .c
                                .get_property(
                                    false,
                                    ch,
                                    xproto::AtomEnum::WM_NAME,
                                    xproto::AtomEnum::ANY,
                                    0,
                                    256,
                                )
                                .ok()
                                .and_then(|c| c.reply().ok())
                                .map(|r| String::from_utf8_lossy(&r.value).into_owned())
                                .unwrap_or_default();
                            let Some(g) = self.c.get_geometry(ch).ok().and_then(|c| c.reply().ok())
                            else {
                                continue;
                            };
                            println!(
                                "WIN 0x{ch:x} depth={depth} {}x{}+{}+{} {:?} {title:?}",
                                g.width, g.height, g.x, g.y, attr.map_state
                            );
                        }
                    }
                }
                "anchors" => {
                    let t = std::fs::read_to_string(rest.trim())
                        .map_err(|e| format!("anchors: {e}"))?;
                    for l in t
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    {
                        let f: Vec<&str> = l.split_whitespace().collect();
                        let v: Vec<i32> = f[1..].iter().filter_map(|x| x.parse().ok()).collect();
                        let r = match v.len() {
                            2 => [v[0], v[1], 0, 0],
                            4 => [v[0], v[1], v[2], v[3]],
                            _ => return Err(format!("bad anchor line {l}")),
                        };
                        self.anchors.insert(f[0].to_string(), r);
                    }
                }
                "applog" => {
                    let p = rest.trim().to_string();
                    let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                    self.applog = Some((p, len));
                }
                "out" => {
                    self.out = rest.trim().to_string();
                    std::fs::create_dir_all(&self.out).map_err(|e| e.to_string())?;
                }
                "step" => {
                    // Close the previous step: settle, screenshot, report its wall time.
                    if let Some(t) = self.step_t.take() {
                        let _ = t;
                    }
                    let name = a.first().ok_or("step: name")?;
                    println!("STEP {name}");
                    self.step_t = Some(Instant::now());
                }
                "snap" => {
                    // MEASURED 2026-12-21: on the headless QA screens both apps present a click's
                    // result 0.2-1.2 s late and the stale frame is stable, so a plain "two equal
                    // frames" settle snapped the previous state. Wait a floor first, then require
                    // the frame to hold across 3 checks 250 ms apart.
                    let name = a.first().ok_or("snap: name")?;
                    let t = Instant::now();
                    let floor = std::env::var("QA_SNAP_FLOOR_MS")
                        .ok()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(2500);
                    std::thread::sleep(Duration::from_millis(floor));
                    let mut prev = self.hash();
                    let mut same = 0;
                    let mut settled = false;
                    while t.elapsed() < Duration::from_millis(9000) {
                        std::thread::sleep(Duration::from_millis(250));
                        let h = self.hash();
                        if h == prev {
                            same += 1;
                            if same >= 3 {
                                settled = true;
                                break;
                            }
                        } else {
                            same = 0;
                        }
                        prev = h;
                    }
                    let p = format!("{}/{name}.png", self.out);
                    self.shot(&p, 0, 0, self.w, self.h)?;
                    if let Some((lp, off)) = self.applog.clone() {
                        let all = std::fs::read(&lp).unwrap_or_default();
                        let from = (off as usize).min(all.len());
                        let _ = std::fs::write(format!("{}/{name}.log", self.out), &all[from..]);
                        self.applog = Some((lp, all.len() as u64));
                    }
                    let step_ms = self.step_t.map(|s| s.elapsed().as_millis()).unwrap_or(0);
                    println!(
                        "RESULT snap {name} settle={}ms{} step={}ms",
                        t.elapsed().as_millis(),
                        if settled { "" } else { " STILL-CHANGING" },
                        step_ms
                    );
                }
                "resize" => {
                    let aux = xproto::ConfigureWindowAux::new()
                        .x(0)
                        .y(0)
                        .width(n(0)? as u32)
                        .height(n(1)? as u32);
                    self.c
                        .configure_window(self.win, &aux)
                        .map_err(|e| e.to_string())?;
                    self.sync();
                    std::thread::sleep(Duration::from_millis(500));
                }
                "alive" => {
                    // A frozen app still has a window; ask its X client to answer a round trip
                    // through the server is not enough, so report the process state instead.
                    let pid = a.first().ok_or("alive: pid")?;
                    let st =
                        std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
                    let state = st
                        .rsplit(')')
                        .next()
                        .and_then(|r| r.split_whitespace().next())
                        .unwrap_or("GONE");
                    println!("RESULT alive {pid} state={state}");
                }
                "echo" => println!("== {rest}"),
                "expectpixel" => {
                    let want = check::parse_hex(a.get(2).ok_or("expectpixel: colour")?)?;
                    let got = self.region_rgb(n(0)?, n(1)?, 1, 1)?;
                    let ok = check::near(&got, want, n(3)? as u8);
                    println!(
                        "RESULT expectpixel {} {} got={:02x}{:02x}{:02x} {}",
                        n(0)?,
                        n(1)?,
                        got[0],
                        got[1],
                        got[2],
                        if ok { "PASS" } else { "FAIL" }
                    );
                    if !ok {
                        return Err(format!("expectpixel: {rest}: got {got:?}"));
                    }
                }
                "expectcolor" => {
                    let want = check::parse_hex(a.get(4).ok_or("expectcolor: colour")?)?;
                    let min: f64 = a
                        .get(6)
                        .ok_or("expectcolor: MINPCT")?
                        .parse()
                        .map_err(|e| format!("expectcolor: {e}"))?;
                    let rgb = self.region_rgb(n(0)?, n(1)?, n(2)?, n(3)?)?;
                    let pct = 100.0 * check::colour_fraction(&rgb, want, n(5)? as u8);
                    let ok = pct >= min;
                    println!(
                        "RESULT expectcolor {rest} got={pct:.3}% {}",
                        if ok { "PASS" } else { "FAIL" }
                    );
                    if !ok {
                        return Err(format!("expectcolor: {rest}: only {pct:.3}%"));
                    }
                }
                "goldens" => self.goldens = rest.trim().to_string(),
                "golden" => {
                    let name = a.first().ok_or("golden: name")?;
                    let (x, y, w, h) = (n(1)?, n(2)?, n(3)?, n(4)?);
                    let fuzz = n(5)? as u8;
                    let max: f64 = a
                        .get(6)
                        .ok_or("golden: MAXPCT")?
                        .parse()
                        .map_err(|e| format!("golden: {e}"))?;
                    if self.goldens.is_empty() {
                        return Err("golden without goldens DIR".into());
                    }
                    let path = std::path::Path::new(&self.goldens).join(format!("{name}.png"));
                    let rgb = self.region_rgb(x, y, w, h)?;
                    if std::env::var("QA_UPDATE_GOLDENS").as_deref() == Ok("1") {
                        check::write_png_rgb(&path, w as u32, h as u32, &rgb)?;
                        println!("RESULT golden {name} UPDATED {}", path.display());
                    } else {
                        let (gw, gh, g) = check::read_png_rgb(&path)?;
                        let res = if (gw, gh) == (w as u32, h as u32) {
                            check::compare(&rgb, &g, fuzz, max / 100.0)
                        } else {
                            check::Golden::Mismatch { bad: 0, total: 0 }
                        };
                        println!("RESULT golden {name} {res:?}");
                        if let check::Golden::Mismatch { bad, total } = res {
                            if !self.out.is_empty() {
                                let p = std::path::Path::new(&self.out)
                                    .join(format!("{name}.actual.png"));
                                check::write_png_rgb(&p, w as u32, h as u32, &rgb)?;
                            }
                            return Err(format!("golden {name}: {bad}/{total} pixels differ (golden {gw}x{gh}, region {w}x{h})"));
                        }
                    }
                }
                "expectlog" => {
                    let (ms, text) = rest.trim().split_once(' ').ok_or("expectlog: MS TEXT")?;
                    let ms: u64 = ms.parse().map_err(|e| format!("expectlog: {e}"))?;
                    let (lp, _) = self.applog.clone().ok_or("expectlog without applog")?;
                    let t = Instant::now();
                    loop {
                        if std::fs::read_to_string(&lp)
                            .unwrap_or_default()
                            .contains(text)
                        {
                            println!(
                                "RESULT expectlog PASS {} ms: {text}",
                                t.elapsed().as_millis()
                            );
                            break;
                        }
                        if t.elapsed() > Duration::from_millis(ms) {
                            return Err(format!("expectlog: not in {lp} after {ms} ms: {text}"));
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                other => return Err(format!("unknown command {other}")),
            }
            self.sync();
            Ok(())
        }
    }

    pub fn main() -> i32 {
        let arg = std::env::args().nth(1).unwrap_or_else(|| "-".into());
        let mut text = String::new();
        let res = if arg == "-" {
            std::io::stdin().read_to_string(&mut text).map(|_| ())
        } else {
            std::fs::read_to_string(&arg).map(|t| text = t)
        };
        if let Err(e) = res {
            eprintln!("mouse-qa: {e}");
            return 2;
        }
        let mut d = match Driver::new() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("mouse-qa: {e}");
                return 2;
            }
        };
        let _ = xproto::Window::default();
        for (i, line) in text.lines().enumerate() {
            if let Err(e) = d.run_line(line) {
                eprintln!("mouse-qa: line {}: {e}", i + 1);
                return 1;
            }
        }
        0
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    std::process::exit(imp::main());
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("mouse-qa: X11 only");
        std::process::exit(2);
    }
}
