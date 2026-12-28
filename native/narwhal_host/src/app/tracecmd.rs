// SPDX-License-Identifier: GPL-3.0-or-later
//! TracePicture (#1303 slice C): closed cut curves around the artwork of a placed Picture.
//!
//! Ported from `narwhal3d/commands.py` (`TracePictureCmd`) and `narwhal3d/trace_picture.py`:
//! the same prompts ("Select picture to trace:", "Press Enter to accept:", "Pick the
//! background color on the picture:"), options (Offset, Background, Color, PickColor,
//! ColorTolerance, InnerCuts, MinHoleArea, Smoothness, remembered across runs), limits
//! and report lines. The tracing itself is the same `narwhal-picture-trace` helper with
//! the same arguments; each traced loop becomes ONE exact closed degree-3 NURBS curve whose
//! spans are the helper's cubic Beziers (triple internal knots: the same curve, span for
//! span, as today's polycurve of those Beziers), all published as ONE Undo record.
//!
//! OURS: the native document embeds the Picture's image, so the helper reads a private
//! temporary copy of it; PickColor reads the clicked pixel of that decoded image (the
//! helper's `--sample-pixel` answers the same RGB); the cut lines preview live from the
//! picture step on (display samples only, recomputed per prompt, never document data).
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use narwhal_command_core::protocol::{
    Arg, Context, Descriptor, Next, OptionEvent, OptionKind, OptionSpec, Protocol, Step, StepKind,
    Value,
};
use std::sync::Arc;

type P3 = [f64; 3];

const SELECT: &str = "Select picture to trace:";
const ACCEPT: &str = "Press Enter to accept:";
const PICK: &str = "Pick the background color on the picture:";
const DEFAULT_OFFSET_IN: f64 = 0.0;
const DEFAULT_MIN_HOLE_IN2: f64 = 0.07;
const TIMEOUT_S: u64 = 120;

pub(super) struct Running {
    proto: Protocol,
    /// The cut lines for the current options (`preview_curves`): display samples only,
    /// never document geometry; recomputed each time the prompt is asked.
    pub(super) preview: Vec<Vec<P3>>,
}

/// The options' remembered values (`TracePictureCmd._sticky`).
pub(super) type Sticky = Vec<(String, Value)>;

fn quiet() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

fn num(name: &str, default: Option<f64>) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::NumberValue,
        default: default.map(Value::Number),
    }
}

fn protocol() -> Protocol {
    Protocol::new(Arc::new(Descriptor {
        name: "TracePicture".into(),
        steps: vec![
            (SELECT.into(), StepKind::Objects),
            (ACCEPT.into(), StepKind::Text),
        ],
        variable_points: false,
        options: vec![
            num("Offset", None),
            OptionSpec {
                name: "Background".into(),
                kind: OptionKind::Enum(vec!["Auto".into(), "Transparent".into(), "Color".into()]),
                default: Some(Value::Text("Auto".into())),
            },
            OptionSpec {
                name: "Color".into(),
                kind: OptionKind::TextValue,
                default: Some(Value::Text("#ffffff".into())),
            },
            OptionSpec {
                name: "PickColor".into(),
                kind: OptionKind::Mode,
                default: None,
            },
            num("ColorTolerance", Some(12.0)),
            OptionSpec {
                name: "InnerCuts".into(),
                kind: OptionKind::Toggle,
                default: Some(Value::Bool(true)),
            },
            num("MinHoleArea", None),
            num("Smoothness", Some(40.0)),
        ],
        preselect_names: 1,
        cancel_on_empty_set: true,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    }))
}

/// `trace_picture.hex_color`.
pub(super) fn hex_color(text: &str) -> Option<String> {
    let raw = text.trim().trim_start_matches('#');
    (raw.len() == 6 && raw.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| format!("#{}", raw.to_lowercase()))
}

/// Metres per document unit (the units `Units` offers).
fn meters_per_unit(code: u32) -> f64 {
    match code {
        1 => 1e-6,
        3 => 1e-2,
        4 => 1.0,
        5 => 1e3,
        6 => 2.54e-8,
        7 => 2.54e-5,
        8 => 0.0254,
        9 => 0.3048,
        10 => 1609.344,
        14 => 0.1,
        17 => 0.9144,
        _ => 1e-3,
    }
}

/// The Picture's frame: origin (lower left), u (width edge) and v (height edge).
#[derive(Clone, Copy, Debug)]
struct Frame {
    origin: P3,
    u: P3,
    v: P3,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn len(a: P3) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

/// `trace_picture._map`: image point (y down) -> world point on the Picture.
fn map(f: &Frame, artwork: (f64, f64), p: (f64, f64)) -> P3 {
    let fx = p.0 / artwork.0;
    let fy = 1.0 - p.1 / artwork.1;
    std::array::from_fn(|i| f.origin[i] + fx * f.u[i] + fy * f.v[i])
}

/// `trace_picture.loop_controls`: each loop's world control points, 3n + 1 for n cubic
/// spans (closing on the first).
fn loop_controls(cut: &serde_json::Value, f: &Frame) -> Result<Vec<Vec<P3>>, String> {
    let unreadable = || "the trace helper returned an unreadable answer".to_string();
    let w = cut["artwork"]["width"].as_f64().ok_or_else(unreadable)?;
    let h = cut["artwork"]["height"].as_f64().ok_or_else(unreadable)?;
    let loops = cut["loops"].as_array().ok_or_else(unreadable)?;
    if !(w > 0.0 && h > 0.0) {
        return Err("the trace helper reported an empty image".into());
    }
    let pt = |v: &serde_json::Value| -> Result<(f64, f64), String> {
        Ok((
            v[0].as_f64().ok_or_else(unreadable)?,
            v[1].as_f64().ok_or_else(unreadable)?,
        ))
    };
    let mut out = Vec::new();
    for l in loops {
        let nodes = l["nodes"].as_array().cloned().unwrap_or_default();
        if nodes.is_empty() {
            continue;
        }
        let mut ctrl = vec![map(f, (w, h), pt(&nodes[0]["anchor"])?)];
        for (i, node) in nodes.iter().enumerate() {
            let next = &nodes[(i + 1) % nodes.len()];
            ctrl.push(map(f, (w, h), pt(&node["out"])?));
            ctrl.push(map(f, (w, h), pt(&next["in"])?));
            ctrl.push(map(f, (w, h), pt(&next["anchor"])?));
        }
        out.push(ctrl);
    }
    Ok(out)
}

/// ONE closed degree-3 NURBS curve whose spans are the cubic Beziers of `ctrl`
/// (`trace_picture.knots`: every breakpoint triple, no superfluous end knots).
fn bezier_chain(ctrl: &[P3]) -> NurbsCurve {
    let spans = (ctrl.len() - 1) / 3;
    NurbsCurve {
        order: 4,
        knots: (0..=spans).flat_map(|i| [i as f64; 3]).collect(),
        cvs: ctrl.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
        rational: false,
    }
}

/// Whether TracePicture can run here.
#[cfg(test)]
pub(super) fn has_helper() -> bool {
    helper_path().is_some()
}

/// `trace_picture.helper_path`.
fn helper_path() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("NARWHAL3D_PICTURE_TRACE") {
        let p = std::path::PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    let os = if cfg!(windows) { "windows" } else { "linux" };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        std::env::consts::ARCH
    };
    let tag = format!("{os}-{arch}");
    let exe = if cfg!(windows) {
        "narwhal-picture-trace.exe"
    } else {
        "narwhal-picture-trace"
    };
    let here = std::env::current_exe().ok()?;
    for dir in here.ancestors().skip(1) {
        for c in [
            dir.join(exe),
            dir.join("artifacts/picture-trace").join(&tag).join(exe),
            dir.join("runtime").join(&tag).join("bin").join(exe),
            dir.join("native/picture_trace/target/release").join(exe),
        ] {
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

/// `trace_picture.run`: the helper's stdout, or its own reason.
fn run(helper: &std::path::Path, args: &[String]) -> Result<String, String> {
    use std::io::Read;
    let mut child = std::process::Command::new(helper)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("the trace helper could not start ({e})"))?;
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if start.elapsed().as_secs() >= TIMEOUT_S {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("tracing took longer than {TIMEOUT_S} s"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let stdout = reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    if !status.success() {
        let reason = stderr
            .lines()
            .find(|l| !l.trim().is_empty())
            .map(|l| {
                l.strip_prefix("narwhal-picture-trace:")
                    .unwrap_or(l)
                    .trim()
                    .to_string()
            })
            .unwrap_or_default();
        return Err(if reason.is_empty() {
            format!("the trace helper failed ({})", status.code().unwrap_or(-1))
        } else {
            reason
        });
    }
    Ok(stdout)
}

/// Python's `repr(float)` (shortest round trip; integral values keep `.0`).
fn py_float(v: f64) -> String {
    let s = format!("{v:?}");
    s
}

impl App {
    fn trace_unit_inches(&self) -> f64 {
        let code = self
            .history
            .authority
            .as_ref()
            .map_or(2, |a| a.doc.units().0);
        meters_per_unit(code) / 0.0254
    }

    /// `_defaults`: Offset and MinHoleArea in model units on first use.
    fn trace_defaults(&mut self, p: &mut Protocol) {
        let inch = 1.0 / self.trace_unit_inches();
        if p.option_value("Offset").is_none() {
            p.set_option_value("Offset", Value::Number(DEFAULT_OFFSET_IN * inch));
        }
        if p.option_value("MinHoleArea").is_none() {
            p.set_option_value(
                "MinHoleArea",
                Value::Number(DEFAULT_MIN_HOLE_IN2 * inch * inch),
            );
        }
    }

    pub(super) fn trace_command(&mut self, word: &str) -> Option<Changed> {
        if !word
            .trim_start_matches(['_', '-'])
            .eq_ignore_ascii_case("TracePicture")
        {
            return None;
        }
        self.hud.cmd.set_last("TracePicture");
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("TracePicture: {e}"));
            return Some(quiet());
        }
        let mut proto = protocol();
        for (k, v) in self.trace_sticky.clone() {
            proto.set_option_value(&k, v);
        }
        self.trace_defaults(&mut proto);
        let selection = self.selection_names();
        let ctx = Context {
            selection: &selection,
            ..Default::default()
        };
        let step = proto.begin(&ctx);
        self.tracing = Some(Running {
            proto,
            preview: Vec::new(),
        });
        if self.trace_args_picture().is_some() && self.trace_frame().is_none() {
            return Some(self.trace_end(
                Some("TracePicture: select a Picture object (place one with Picture)".into()),
                false,
            ));
        }
        Some(self.trace_step(step))
    }

    fn trace_args_picture(&self) -> Option<String> {
        let r = self.tracing.as_ref()?;
        match r.proto.args.first() {
            Some(Arg::Text(t)) => Some(t.clone()),
            Some(Arg::Names(v)) => v.first().cloned(),
            _ => None,
        }
    }

    /// The picked Picture's frame and decoded image.
    fn trace_picture(&self) -> Option<(Frame, Arc<crate::document::Picture>, [u8; 16])> {
        let name = self.trace_args_picture()?;
        let id = self.nzc_resolve(&name)?;
        let pic = self.scene.doc.pictures.get(&id.0)?.clone();
        let c = pic.corners;
        let f = Frame {
            origin: c[0],
            u: sub(c[1], c[0]),
            v: sub(c[3], c[0]),
        };
        Some((f, pic, id.0))
    }

    fn trace_frame(&self) -> Option<Frame> {
        self.trace_picture().map(|t| t.0)
    }

    fn trace_end(&mut self, msg: Option<String>, changed: bool) -> Changed {
        self.tracing = None;
        if let Some(m) = msg.filter(|m| !m.is_empty()) {
            self.hud.cmd.message(m);
        }
        self.sync();
        Changed {
            geometry: changed,
            ..quiet()
        }
    }

    pub(super) fn trace_cancel(&mut self) -> Changed {
        self.trace_end(Some("TracePicture cancelled".into()), false)
    }

    pub(super) fn trace_step_kind(&self) -> Option<StepKind> {
        let r = self.tracing.as_ref()?;
        if r.proto.has_pending_option() {
            return None;
        }
        r.proto.current_kind()
    }

    /// `preview_curves`: after the picture step, the helper's loops for the current
    /// options, sampled for drawing. A trace error previews nothing (as today).
    fn trace_refresh_preview(&mut self) {
        let past_select = self
            .tracing
            .as_ref()
            .is_some_and(|r| r.proto.step_index >= 1);
        let preview = if past_select {
            self.trace_loops()
                .map(|(loops, _)| {
                    loops
                        .iter()
                        .map(|c| crate::tess::sample_curve(&bezier_chain(c), 0.0))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if let Some(r) = self.tracing.as_mut() {
            r.preview = preview;
        }
    }

    fn trace_label(&self) -> Option<String> {
        let r = self.tracing.as_ref()?;
        r.proto.steps().get(r.proto.step_index).map(|s| s.0.clone())
    }

    fn trace_ask(&mut self) {
        self.trace_refresh_preview();
        let Some(r) = &self.tracing else { return };
        let text = r.proto.prompt();
        self.sync();
        self.hud.cmd.message(text);
    }

    fn trace_step(&mut self, step: Step) -> Changed {
        if step.clear_selection {
            self.scene.selected.clear();
        }
        match step.next {
            Next::Execute => self.trace_execute(),
            Next::Finish | Next::Done => self.trace_end(step.message, false),
            Next::Continue => {
                if let Some(m) = step.message.filter(|m| !m.is_empty()) {
                    self.hud.cmd.message(m);
                }
                self.trace_ask();
                quiet()
            }
        }
    }

    /// `on_option_set`: limits (an invalid value is put back), Color sets Background.
    fn trace_option(&mut self, name: &str, value: &Value) -> Option<String> {
        let r = self.tracing.as_mut()?;
        let back = |sticky: &Sticky, name: &str, default: Option<Value>| {
            sticky
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .or(default)
        };
        let n = match value {
            Value::Number(n) => Some(*n),
            _ => None,
        };
        let limits = match name {
            "ColorTolerance" => Some((0.0, 60.0, 12.0)),
            "Smoothness" => Some((0.0, 100.0, 40.0)),
            _ => None,
        };
        if let (Some((lo, hi, d)), Some(n)) = (limits, n) {
            if !(lo..=hi).contains(&n) {
                if let Some(v) = back(&self.trace_sticky, name, Some(Value::Number(d))) {
                    r.proto.set_option_value(name, v);
                }
                return Some(format!(
                    "TracePicture: {name} must be between {} and {}",
                    narwhal_command_core::text::format_g(lo),
                    narwhal_command_core::text::format_g(hi)
                ));
            }
        }
        if name == "MinHoleArea" && n.is_some_and(|n| n < 0.0) {
            let inch = 1.0 / self.trace_unit_inches();
            let d = Value::Number(DEFAULT_MIN_HOLE_IN2 * inch * inch);
            if let Some(v) = back(&self.trace_sticky, name, Some(d)) {
                self.tracing.as_mut()?.proto.set_option_value(name, v);
            }
            return Some("TracePicture: MinHoleArea cannot be negative".into());
        }
        let r = self.tracing.as_mut()?;
        if name == "Color" {
            let text = match value {
                Value::Text(t) => t.clone(),
                _ => String::new(),
            };
            match hex_color(&text) {
                None => {
                    let d = Value::Text("#ffffff".into());
                    if let Some(v) = back(&self.trace_sticky, name, Some(d)) {
                        r.proto.set_option_value(name, v);
                    }
                    return Some("TracePicture: Color must look like #ffffff".into());
                }
                Some(c) => {
                    r.proto.set_option_value("Color", Value::Text(c));
                    r.proto
                        .set_option_value("Background", Value::Text("Color".into()));
                }
            }
        }
        self.trace_remember();
        None
    }

    fn trace_remember(&mut self) {
        let Some(r) = self.tracing.as_ref() else {
            return;
        };
        let keys = [
            "Offset",
            "Background",
            "Color",
            "ColorTolerance",
            "InnerCuts",
            "MinHoleArea",
            "Smoothness",
        ];
        let now: Sticky = keys
            .iter()
            .filter_map(|k| r.proto.option_value(k).map(|v| (k.to_string(), v.clone())))
            .collect();
        for (k, v) in now {
            self.trace_sticky.retain(|(n, _)| *n != k);
            self.trace_sticky.push((k, v));
        }
    }

    pub(super) fn trace_input(&mut self, line: &str) -> Changed {
        let selection = self.selection_names();
        let [origin, x, y, z] = self.scene.camera().cplane;
        let cplane = narwhal_command_core::protocol::CPlane { origin, x, y, z };
        let ctx = Context {
            selection: &selection,
            cplane,
            ..Default::default()
        };
        let label = self.trace_label();
        let raw = line.trim();
        let Some(r) = self.tracing.as_mut() else {
            return Changed::default();
        };
        let is_option = r.proto.has_pending_option() || r.proto.matches_any_option(raw);
        if label.as_deref() == Some(PICK) && !raw.is_empty() && !is_option {
            return match narwhal_command_core::text::parse_point(raw, &cplane, None, "Millimeters")
            {
                Ok(p) => self.trace_pick(p),
                Err(e) => {
                    self.hud.cmd.message(e);
                    self.trace_ask();
                    quiet()
                }
            };
        }
        if label.as_deref() == Some(ACCEPT) && !raw.is_empty() && !is_option {
            self.hud
                .cmd
                .message("TracePicture: press Enter to accept".to_string());
            self.trace_ask();
            return quiet();
        }
        // `_enter_default`: Enter at the accept prompt accepts.
        if label.as_deref() == Some(ACCEPT) && raw.is_empty() && !r.proto.has_pending_option() {
            return self.trace_execute();
        }
        let before = r.proto.step_index;
        let (step, event) = r.proto.feed_text_with_option_event(line, &ctx);
        let after = r.proto.step_index;
        match event {
            Some(OptionEvent::Mode(m)) if m == "PickColor" => {
                let r = self.tracing.as_mut().expect("running");
                if r.proto.step_index < 1 {
                    self.hud
                        .cmd
                        .message("TracePicture: select the picture first".to_string());
                } else {
                    let at = r.proto.step_index;
                    if label.as_deref() != Some(PICK) {
                        r.proto.replace_steps_from(
                            at,
                            vec![
                                (PICK.into(), StepKind::Point),
                                (ACCEPT.into(), StepKind::Text),
                            ],
                        );
                    }
                }
                self.trace_ask();
                return quiet();
            }
            Some(OptionEvent::Set(name, value)) => {
                if let Some(m) = self.trace_option(&name, &value) {
                    self.hud.cmd.message(m);
                    self.trace_ask();
                    return quiet();
                }
            }
            _ => {}
        }
        if before == 0 && after == 1 {
            let mut p = self.tracing.take().expect("running").proto;
            self.trace_defaults(&mut p);
            self.tracing = Some(Running {
                proto: p,
                preview: Vec::new(),
            });
            if self.trace_frame().is_none() {
                return self.trace_end(
                    Some("TracePicture: select a Picture object (place one with Picture)".into()),
                    false,
                );
            }
        }
        self.trace_step(step)
    }

    pub(super) fn trace_click(&mut self, x: f64, y: f64) -> Changed {
        match self.trace_step_kind() {
            Some(StepKind::Objects) => {
                let Some(k) = self.pick_object(x, y) else {
                    return Changed::default();
                };
                let name = self.scene.doc.objects[k as usize].id_string();
                if !self.scene.selected.contains(&k) {
                    self.scene.selected.push(k);
                    self.scene.selected.sort_unstable();
                }
                self.trace_input(&name)
            }
            Some(StepKind::Point) => match self.snapped(x, y) {
                Some(p) => self.trace_pick(p.point),
                None => Changed::default(),
            },
            _ => Changed::default(),
        }
    }

    /// PickColor's point: the image pixel under it becomes the background colour.
    fn trace_pick(&mut self, p: P3) -> Changed {
        let Some((f, pic, _)) = self.trace_picture() else {
            return self.trace_end(
                Some("TracePicture: the picture or the trace helper is unavailable".into()),
                true,
            );
        };
        // `picture.uv_of`: the point's frame coordinates (least squares on u, v).
        let d = sub(p, f.origin);
        let (uu, uv, vv) = (
            f.u.iter().map(|c| c * c).sum::<f64>(),
            (0..3).map(|i| f.u[i] * f.v[i]).sum::<f64>(),
            f.v.iter().map(|c| c * c).sum::<f64>(),
        );
        let (du, dv) = (
            (0..3).map(|i| d[i] * f.u[i]).sum::<f64>(),
            (0..3).map(|i| d[i] * f.v[i]).sum::<f64>(),
        );
        let det = uu * vv - uv * uv;
        let (u, v) = ((du * vv - dv * uv) / det, (dv * uu - du * uv) / det);
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            self.hud
                .cmd
                .message("TracePicture: pick a point on the picture".to_string());
            self.trace_ask();
            return quiet();
        }
        let (w, h) = (pic.width as usize, pic.height as usize);
        let px = ((u * w as f64) as usize).min(w - 1);
        let py = (((1.0 - v) * h as f64) as usize).min(h - 1);
        let at = (py * w + px) * 4;
        let color = format!(
            "#{:02x}{:02x}{:02x}",
            pic.rgba[at],
            pic.rgba[at + 1],
            pic.rgba[at + 2]
        );
        let r = self.tracing.as_mut().expect("running");
        r.proto
            .set_option_value("Color", Value::Text(color.clone()));
        r.proto
            .set_option_value("Background", Value::Text("Color".into()));
        let at = r.proto.step_index;
        r.proto
            .replace_steps_from(at, vec![(ACCEPT.into(), StepKind::Text)]);
        self.trace_remember();
        self.hud.cmd.message(format!("Background color {color}"));
        self.trace_ask();
        quiet()
    }

    /// The helper's arguments (`trace_picture.helper_args`) for the image at `image`.
    fn trace_helper_args(
        &self,
        image: &std::path::Path,
        pixel_width: u32,
        f: &Frame,
    ) -> Result<Vec<String>, String> {
        let r = self.tracing.as_ref().ok_or("not running")?;
        let number = |k: &str| match r.proto.option_value(k) {
            Some(Value::Number(n)) => *n,
            _ => 0.0,
        };
        let text = |k: &str| match r.proto.option_value(k) {
            Some(Value::Text(t)) => t.clone(),
            _ => String::new(),
        };
        let to_in = self.trace_unit_inches();
        let width_in = len(f.u) * to_in;
        if width_in.is_nan() || width_in <= 0.0 || pixel_width == 0 {
            return Err("the picture has no size".into());
        }
        let mut args = vec![
            image.display().to_string(),
            "--format".into(),
            "json".into(),
            "--dpi".into(),
            py_float(pixel_width as f64 / width_in),
            "--offset-in".into(),
            py_float(number("Offset") * to_in),
            "--ignore-holes-under-in2".into(),
            py_float(number("MinHoleArea").max(0.0) * to_in * to_in),
            "--background-tolerance".into(),
            py_float(number("ColorTolerance")),
            "--smoothness".into(),
            py_float(number("Smoothness")),
            "--background".into(),
        ];
        let background = text("Background");
        if background == "Color" {
            args.push(
                hex_color(&text("Color")).ok_or("Background=Color needs a colour like #ffffff")?,
            );
        } else {
            args.push(background.to_lowercase());
        }
        if !matches!(r.proto.option_value("InnerCuts"), Some(Value::Bool(true))) {
            args.push("--no-inner-cuts".into());
        }
        Ok(args)
    }

    fn trace_loops(&self) -> Result<(Vec<Vec<P3>>, String), String> {
        let (f, pic, id) = self
            .trace_picture()
            .ok_or("select a Picture object (place one with Picture)")?;
        let helper = helper_path()
            .ok_or("the trace helper is not built (run scripts/setup_dev_native.sh)")?;
        let a = self.history.authority.as_ref().ok_or("no document")?;
        let bytes = a
            .doc
            .picture_image(narwhal_host_document::Id(id))
            .map_err(|e| e.message().to_string())?
            .map(|(_, b)| b.to_vec())
            .ok_or("the picture's image cannot be found")?;
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let ext = if bytes.starts_with(b"\x89PNG") {
            "png"
        } else {
            "jpg"
        };
        let path =
            std::env::temp_dir().join(format!("narwhal-trace-{}-{seq}.{ext}", std::process::id()));
        std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
        let args = self.trace_helper_args(&path, pic.width, &f);
        let out = args.and_then(|args| run(&helper, &args));
        let _ = std::fs::remove_file(&path);
        let cut: serde_json::Value = serde_json::from_str(&out?)
            .map_err(|_| "the trace helper returned an unreadable answer".to_string())?;
        let name = self.label_of(narwhal_host_document::Id(id));
        Ok((loop_controls(&cut, &f)?, name))
    }

    fn trace_execute(&mut self) -> Changed {
        if self.trace_frame().is_none() {
            return self.trace_end(
                Some("TracePicture: select a Picture object (place one with Picture)".into()),
                false,
            );
        }
        let (loops, name) = match self.trace_loops() {
            Ok(v) => v,
            Err(e) => {
                return self.trace_end(
                    Some(format!("TracePicture: {e}. Nothing was created.")),
                    false,
                )
            }
        };
        if loops.is_empty() {
            return self.trace_end(
                Some("TracePicture: no artwork was found. Nothing was created.".into()),
                false,
            );
        }
        let curves: Vec<Geometry> = loops
            .iter()
            .map(|c| Geometry::Curve(bezier_chain(c)))
            .collect();
        let attrs = self.history.named("Curve", curves.iter().map(|_| None));
        self.history.set_new_attrs(attrs, Vec::new());
        let made = self
            .history
            .add_all(&mut self.scene.doc, curves, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        match made {
            Ok(m) => self.trace_end(
                Some(format!("Created {} cut curve(s) from {name}", m.len())),
                true,
            ),
            Err(e) => self.trace_end(Some(format!("TracePicture: {e}")), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_is_one_closed_cubic_chain_of_its_beziers() {
        let f = Frame {
            origin: [1.0, 2.0, 0.0],
            u: [10.0, 0.0, 0.0],
            v: [0.0, 5.0, 0.0],
        };
        let cut = serde_json::json!({
            "artwork": {"width": 100.0, "height": 50.0},
            "loops": [{"nodes": [
                {"anchor": [0.0, 0.0], "in": [0.0, 10.0], "out": [10.0, 0.0]},
                {"anchor": [100.0, 50.0], "in": [90.0, 50.0], "out": [100.0, 40.0]}
            ]}]
        });
        let loops = loop_controls(&cut, &f).unwrap();
        assert_eq!(loops.len(), 1);
        let ctrl = &loops[0];
        assert_eq!(ctrl.len(), 7);
        // Image (0, 0) is the top-left corner: v up.
        assert_eq!(ctrl[0], [1.0, 7.0, 0.0]);
        assert_eq!(ctrl[3], [11.0, 2.0, 0.0]);
        assert_eq!(ctrl[6], ctrl[0]);
        let c = bezier_chain(ctrl);
        assert_eq!(c.order, 4);
        assert_eq!(c.knots, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0]);
        assert_eq!(c.cvs.len() / 4, 7);
        assert_eq!(c.knots.len(), c.cvs.len() / 4 + c.order - 2);
    }

    #[test]
    fn colours_and_units() {
        assert_eq!(hex_color("FFAA00").as_deref(), Some("#ffaa00"));
        assert_eq!(hex_color("#12345"), None);
        assert_eq!(hex_color("#gg0000"), None);
        assert!((meters_per_unit(8) / 0.0254 - 1.0).abs() < 1e-15);
        assert_eq!(py_float(300.0), "300.0");
    }

    #[test]
    fn trace_picture_is_host_run_and_not_refused() {
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&"TracePicture"));
        assert!(crate::commands::refusal("tracepicture").is_none());
    }

    /// The whole command on a placed Picture, through the real helper when it is built
    /// (`NARWHAL3D_PICTURE_TRACE` or a runtime copy); skipped, saying so, otherwise.
    #[test]
    fn traces_a_placed_picture_as_one_undo_record() {
        use super::super::tests::{app, typed};
        if helper_path().is_none() {
            eprintln!("SKIP: narwhal-picture-trace is not built");
            return;
        }
        let mut a = app();
        // A white 40x20 PNG with a black 20x10 block in the middle.
        let (w, h) = (40u32, 20u32);
        let mut rgba = vec![255u8; (w * h * 4) as usize];
        for y in 5..15 {
            for x in 10..30 {
                let i = ((y * w + x) * 4) as usize;
                rgba[i..i + 3].copy_from_slice(&[0, 0, 0]);
            }
        }
        let png = crate::document::encode_png(w, h, &rgba).unwrap();
        let dir = std::env::temp_dir().join(format!("nw-trace-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("block.png");
        std::fs::write(&path, png).unwrap();
        typed(
            &mut a,
            &format!("Picture {}\n0,0,0\n40,20,0\n", path.display()),
        );
        assert_eq!(
            a.scene.doc.pictures.len(),
            1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let pic = a.scene.doc.objects.last().unwrap().id_string();
        let undo = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, &format!("TracePicture\n{pic}\nBackground=Color\n"));
        // Live preview: the cut loop is drawn on the picture before Enter, as display
        // samples only -- no object and no Undo record yet.
        let objects = a.scene.doc.objects.len();
        let wires = a.command_curve_preview([0.0; 3]).expect("trace preview");
        assert_eq!(wires.len(), 1, "{:?}", a.hud.cmd.transcript());
        assert!(wires[0].len() > 4);
        assert!(wires[0]
            .iter()
            .all(|p| (-1.0..=41.0).contains(&p[0]) && (-1.0..=21.0).contains(&p[1])));
        assert_eq!(a.scene.doc.objects.len(), objects);
        assert_eq!(a.history.authority.as_ref().unwrap().doc.undo_count(), undo);
        typed(&mut a, "\n");
        assert!(a.tracing.is_none());
        let last = a.hud.cmd.transcript().last().cloned().unwrap();
        assert!(
            last.starts_with("Created 1 cut curve(s) from"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let doc = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(doc.undo_count(), undo + 1);
        let Geometry::Curve(c) = &a.scene.doc.objects.last().unwrap().geometry else {
            panic!("a curve")
        };
        assert_eq!(c.order, 4);
        assert!(!c.rational);
        // Closed, and inside the picture.
        let n = c.cvs.len() / 4;
        assert_eq!(&c.cvs[0..3], &c.cvs[(n - 1) * 4..(n - 1) * 4 + 3]);
        for p in c.cvs.chunks(4) {
            assert!(
                (-1.0..=41.0).contains(&p[0]) && (-1.0..=21.0).contains(&p[1]),
                "{p:?}"
            );
        }
        typed(&mut a, "Undo\n");
        assert!(matches!(
            a.scene.doc.objects.last().unwrap().geometry,
            Geometry::Brep { .. }
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
