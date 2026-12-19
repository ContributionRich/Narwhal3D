//! The Smart Patch popup: an always-on-top egui window with live preview.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Color32, ComboBox, DragValue, Grid, RichText, ScrollArea, Sense, Slider, Ui};
use patch_core::boundary::build_layout;
use patch_core::demo;
use patch_core::math::Vec3;
use patch_core::render::{Camera, RenderOptions, ScreenProjector, ShadingMode};
use patch_core::spec::*;

use crate::controller::{Command, PatchController};
use crate::persist::{self, Persisted};
use crate::preview::{PreviewCache, PreviewWorker};

const ACCENT: Color32 = Color32::from_rgb(240, 170, 60);
const OK: Color32 = Color32::from_rgb(110, 210, 140);
const BAD: Color32 = Color32::from_rgb(240, 110, 110);
const DIM: Color32 = Color32::from_rgb(150, 155, 165);

fn tip(r: egui::Response, text: &str) -> egui::Response {
    r.on_hover_text(text)
}

/// Popup application state.
pub struct PatchApp {
    pub controller: PatchController,
    preview_worker: Option<PreviewWorker>,
    pub preview: PreviewCache,
    pub opts: RenderOptions,
    preview_dirty: bool,
    screenshot: Option<PathBuf>,
    screenshot_sent: bool,
    frames: usize,
    save_dirty: bool,
    saved_at: Instant,
    loop_status: Option<Result<String, String>>,
    loop_rev: u64,
    config_path: PathBuf,
    pub status_expanded: bool,
}

impl PatchApp {
    pub fn new(cc: &eframe::CreationContext<'_>, config_path: PathBuf) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let saved = persist::load_from(&config_path);
        let spec = saved
            .spec
            .clone()
            .unwrap_or_else(|| demo::by_name(&saved.last_demo).unwrap_or_else(demo::four_sided));
        let mut app = Self {
            controller: PatchController::with_worker(spec),
            preview_worker: Some(PreviewWorker::spawn()),
            preview: PreviewCache::default(),
            opts: saved.render,
            preview_dirty: true,
            screenshot: None,
            screenshot_sent: false,
            frames: 0,
            save_dirty: false,
            saved_at: Instant::now(),
            loop_status: None,
            loop_rev: u64::MAX,
            config_path,
            status_expanded: false,
        };
        app.opts.width = app.opts.width.clamp(160, 1024);
        app.opts.height = app.opts.height.clamp(120, 768);
        app
    }

    /// Window-free app for headless UI tests: inline solves, synchronous
    /// previews.
    pub fn headless(config_path: PathBuf) -> Self {
        let mut controller = PatchController::new(demo::four_sided());
        controller.solve_now();
        Self {
            controller,
            preview_worker: None,
            preview: PreviewCache::default(),
            opts: RenderOptions {
                width: 320,
                height: 240,
                mesh_samples: 20,
                ..RenderOptions::default()
            },
            preview_dirty: true,
            screenshot: None,
            screenshot_sent: false,
            frames: 0,
            save_dirty: false,
            saved_at: Instant::now(),
            loop_status: None,
            loop_rev: u64::MAX,
            config_path,
            status_expanded: true,
        }
    }

    pub fn with_screenshot(mut self, path: PathBuf) -> Self {
        self.screenshot = Some(path);
        self
    }

    pub(crate) fn command(&mut self, cmd: Command) {
        if self.controller.apply(cmd) {
            self.preview_dirty = true;
            self.save_dirty = true;
        }
    }

    /// Submit a preview render (worker) or render inline (headless).
    fn request_preview(&mut self, ctx: &egui::Context) {
        let Some(result) = self.controller.result.clone() else {
            return;
        };
        let rev = self.controller.revision();
        if let Some(w) = &mut self.preview_worker {
            if w.pending() && w.latest() == rev {
                return;
            }
            w.submit(rev, result, self.opts.clone());
            self.preview_dirty = false;
        } else {
            let t0 = Instant::now();
            let image = patch_core::render::render_result(&result, &self.opts);
            self.preview.render_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let resp = crate::preview::PreviewResponse {
                revision: rev,
                image,
            };
            self.preview.upload(ctx, resp);
            self.controller.mark_preview_rendered();
            self.preview_dirty = false;
        }
    }

    fn pump(&mut self, ctx: &egui::Context) {
        self.controller.poll();
        if let Some(w) = &mut self.preview_worker {
            if let Some(resp) = w.try_latest() {
                self.preview.upload(ctx, resp);
                self.controller.mark_preview_rendered();
            }
        }
        let result_ready = self.controller.result.is_some();
        if result_ready && (self.preview_dirty || self.controller.needs_preview()) {
            self.request_preview(ctx);
        }
        if self.controller.is_solving()
            || self
                .preview_worker
                .as_ref()
                .map(|w| w.pending())
                .unwrap_or(false)
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        let rev = self.controller.revision();
        if self.loop_rev != rev {
            self.loop_rev = rev;
            self.loop_status = Some(match build_layout(&self.controller.spec) {
                Ok(_) => Ok("valid".to_string()),
                Err(e) => Err(e.to_string()),
            });
        }
        if self.save_dirty && self.saved_at.elapsed() > Duration::from_secs(1) {
            self.save_settings();
        }
    }

    fn save_settings(&mut self) {
        let saved = Persisted {
            spec: Some(self.controller.spec.clone()),
            render: self.opts.clone(),
            last_demo: String::new(),
            preview_visible: true,
        };
        let _ = persist::save_to(&self.config_path, &saved);
        self.save_dirty = false;
        self.saved_at = Instant::now();
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let (esc, enter) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Enter),
            )
        });
        if esc {
            self.command(Command::Cancel);
        }
        if enter {
            self.command(Command::Apply);
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z)) {
            self.command(Command::Undo);
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Y)) {
            self.command(Command::Redo);
        }
    }

    /// Full popup UI.  Called by `eframe::App::update` and directly by
    /// headless tests.
    pub fn ui(&mut self, ctx: &egui::Context) {
        self.handle_shortcuts(ctx);
        self.pump(ctx);

        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Smart Patch").strong().color(ACCENT));
                let mut demo_name = String::new();
                ComboBox::from_id_salt("demo-picker")
                    .selected_text("Example")
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        for name in demo::DEMO_NAMES {
                            if ui.selectable_label(false, name).clicked() {
                                demo_name = name.to_string();
                            }
                        }
                    });
                if !demo_name.is_empty() {
                    self.command(Command::LoadDemo(demo_name));
                }
                let undo = ui.add_enabled(self.controller.can_undo(), egui::Button::new("Undo"));
                if tip(undo, "Undo (Cmd+Z)").clicked() {
                    self.command(Command::Undo);
                }
                let redo = ui.add_enabled(self.controller.can_redo(), egui::Button::new("Redo"));
                if tip(redo, "Redo (Cmd+Y)").clicked() {
                    self.command(Command::Redo);
                }
                let reset = ui.button("Reset");
                if tip(reset, "Reset to the last applied patch").clicked() {
                    self.command(Command::Reset);
                }
                let apply = ui.add(
                    egui::Button::new(RichText::new("Apply").strong())
                        .fill(Color32::from_rgb(50, 90, 60)),
                );
                if tip(apply, "Accept the current patch (Enter)").clicked() {
                    self.command(Command::Apply);
                }
                let cancel = ui.button("Cancel");
                if tip(cancel, "Discard changes (Escape)").clicked() {
                    self.command(Command::Cancel);
                }
            });
        });

        egui::SidePanel::left("controls")
            .resizable(true)
            .default_width(360.0)
            .width_range(300.0..=560.0)
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.inputs_section(ui);
                        self.mode_section(ui);
                        self.spans_section(ui);
                        self.continuity_section(ui);
                        self.projection_section(ui);
                        self.analysis_section(ui);
                    });
            });

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            self.status_bar(ui);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            self.preview_ui(ui);
        });

        self.maybe_screenshot(ctx);
    }

    fn inputs_section(&mut self, ui: &mut Ui) {
        egui::CollapsingHeader::new("Inputs")
            .default_open(true)
            .show(ui, |ui| {
                let spec = self.controller.spec.clone();
                ui.horizontal(|ui| {
                    ui.label(format!("Boundary edges: {}", spec.edges.len()));
                    match &self.loop_status {
                        Some(Ok(s)) => ui.colored_label(OK, format!("loop {s}")),
                        Some(Err(e)) => ui
                            .colored_label(BAD, "loop invalid")
                            .on_hover_text(e.clone()),
                        None => ui.colored_label(DIM, "loop ?"),
                    };
                });
                ui.horizontal_wrapped(|ui| {
                    let b = ui.button("+ edge from example");
                    if tip(
                        b,
                        "Load the four-sided example (real edge picking happens in the preview)",
                    )
                    .clicked()
                    {
                        self.command(Command::LoadDemo("four".into()));
                    }
                    let b = ui.button("+ interior point");
                    if tip(b, "Add a hard interior point at the patch centre").clicked() {
                        let (u0, u1, v0, v1) = self
                            .controller
                            .result
                            .as_ref()
                            .map(|r| patch_core::boundary::surface_domain(&r.surface))
                            .unwrap_or((0.0, 1.0, 0.0, 1.0));
                        let p = self
                            .controller
                            .result
                            .as_ref()
                            .map(|r| r.surface.eval(0.5 * (u0 + u1), 0.5 * (v0 + v1)))
                            .unwrap_or(Vec3::new(1.0, 1.0, 0.3));
                        self.command(Command::AddInteriorPoint {
                            point: p,
                            hard: true,
                        });
                    }
                    let b = ui.button("+ neighbour");
                    if tip(b, "Create a neighbour surface from the selected edge").clicked() {
                        let edge = self.controller.selected_edge.unwrap_or(0);
                        self.command(Command::AddNeighbourFromEdge { edge });
                    }
                    let b = ui.button("clear interior");
                    if tip(b, "Remove interior points and guide curves").clicked() {
                        self.command(Command::ClearInterior);
                    }
                    let b = ui.button("clear neighbours");
                    if tip(b, "Remove neighbour surfaces and continuity links").clicked() {
                        self.command(Command::ClearNeighbours);
                    }
                });
                ui.label(
                    RichText::new(format!(
                        "interior points {} · guide curves {} · neighbours {}",
                        spec.interior_points.len(),
                        spec.interior_curves.len(),
                        spec.neighbours.len()
                    ))
                    .color(DIM),
                );
                ui.separator();
                ui.label(RichText::new("Per-edge continuity").strong());
                for (k, e) in spec.edges.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let name = if e.name.is_empty() {
                            format!("edge {k}")
                        } else {
                            format!("{} ({k})", e.name)
                        };
                        ui.label(name);
                        let mut cont = e.continuity;
                        ComboBox::from_id_salt(("cont", k))
                            .selected_text(cont.short())
                            .show_ui(ui, |ui| {
                                for c in [
                                    Continuity::G0,
                                    Continuity::G1,
                                    Continuity::G2,
                                    Continuity::G3,
                                ] {
                                    ui.selectable_value(
                                        &mut cont,
                                        c,
                                        format!("{} {}", c.short(), c.label()),
                                    );
                                }
                            });
                        if cont != e.continuity {
                            self.command(Command::SetContinuity {
                                edge: k,
                                continuity: cont,
                            });
                        }
                        let mut natural = e.natural;
                        if tip(
                            ui.checkbox(&mut natural, "natural"),
                            "Use the neighbour's exact boundary curve for this edge",
                        )
                        .changed()
                        {
                            self.command(Command::ToggleNaturalEdge { edge: k });
                        }
                        match e.neighbour {
                            Some(nb) => {
                                ui.colored_label(OK, format!("nb {nb}"));
                            }
                            None => {
                                ui.colored_label(DIM, "no neighbour");
                            }
                        }
                    });
                }
            });
    }

    fn mode_section(&mut self, ui: &mut Ui) {
        egui::CollapsingHeader::new("Fit mode")
            .default_open(true)
            .show(ui, |ui| {
                let s = self.controller.spec.settings.clone();
                let mut auto = s.auto_fit;
                if tip(
                    ui.checkbox(&mut auto, "Auto fit"),
                    "Start minimal and insert knots until the tolerance is met (span count stays low)",
                )
                .changed()
                {
                    self.command(Command::SetAuto(auto));
                }
                ui.add_enabled_ui(!auto, |ui| {
                    Grid::new("explicit-mode").num_columns(2).show(ui, |ui| {
                        ui.label("Degree");
                        ui.horizontal(|ui| {
                            let mut du = s.degree_u;
                            if tip(ui.add(DragValue::new(&mut du).range(1..=5)), "Degree in U").changed() {
                                self.command(Command::SetDegree { u: du, v: s.degree_v });
                            }
                            ui.label("×");
                            let mut dv = s.degree_v;
                            if tip(ui.add(DragValue::new(&mut dv).range(1..=5)), "Degree in V").changed() {
                                self.command(Command::SetDegree { u: s.degree_u, v: dv });
                            }
                        });
                        ui.end_row();
                        ui.label("Spans");
                        ui.horizontal(|ui| {
                            let mut su = s.spans_u;
                            if tip(ui.add(DragValue::new(&mut su).range(1..=32)), "Spans in U").changed() {
                                self.command(Command::SetSpans { u: su, v: s.spans_v });
                            }
                            ui.label("×");
                            let mut sv = s.spans_v;
                            if tip(ui.add(DragValue::new(&mut sv).range(1..=32)), "Spans in V").changed() {
                                self.command(Command::SetSpans { u: s.spans_u, v: sv });
                            }
                        });
                        ui.end_row();
                    });
                    if let Some(r) = &self.controller.result {
                        ui.label(
                            RichText::new(format!(
                                "control vertices: {} ({} free)",
                                r.metrics.cv_count, r.metrics.unknown_count
                            ))
                            .color(DIM),
                        );
                    }
                    let mut show_cv = self.opts.show_cv_net;
                    if tip(ui.checkbox(&mut show_cv, "Show CV net"), "Draw the control net over the preview").changed() {
                        self.opts.show_cv_net = show_cv;
                        self.preview_dirty = true;
                    }
                });
            });
    }

    fn spans_section(&mut self, ui: &mut Ui) {
        egui::CollapsingHeader::new("Spans & control vertices")
            .default_open(false)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if tip(ui.button("+ span"), "Add one span in each direction").clicked() {
                        self.command(Command::AddSpan);
                    }
                    if tip(ui.button("− span"), "Remove one span in each direction").clicked() {
                        self.command(Command::RemoveSpan);
                    }
                    if tip(
                        ui.button("Rebuild knots"),
                        "Discard explicit knots and rebuild uniformly",
                    )
                    .clicked()
                    {
                        self.command(Command::RebuildKnots);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if tip(
                        ui.button("Lock selected CV"),
                        "Pin the CV selected in the preview",
                    )
                    .clicked()
                    {
                        self.command(Command::LockSelected);
                    }
                    if tip(ui.button("Lock row"), "Pin every CV in the selected row").clicked() {
                        self.command(Command::LockRow);
                    }
                    if tip(
                        ui.button("Lock column"),
                        "Pin every CV in the selected column",
                    )
                    .clicked()
                    {
                        self.command(Command::LockColumn);
                    }
                    if tip(ui.button("Relax rest"), "Release every locked CV").clicked() {
                        self.command(Command::RelaxAll);
                    }
                });
                match self.controller.selected_cv {
                    Some((i, j)) => {
                        let cur = self
                            .controller
                            .result
                            .as_ref()
                            .and_then(|r| {
                                r.surface.control.get(i).and_then(|row| row.get(j)).copied()
                            })
                            .unwrap_or(Vec3::zero());
                        ui.horizontal(|ui| {
                            ui.label(format!("selected CV ({i}, {j})"));
                            let mut p = cur;
                            let mut moved = false;
                            for (label, c) in [("x", &mut p.x), ("y", &mut p.y), ("z", &mut p.z)] {
                                moved |= tip(
                                    ui.add(DragValue::new(c).speed(0.01).prefix(label)),
                                    "Move this CV (re-solve)",
                                )
                                .changed();
                            }
                            if moved {
                                self.command(Command::MoveSelectedCv(p));
                            }
                        });
                    }
                    None => {
                        ui.label(RichText::new("click a CV in the preview to select").color(DIM));
                    }
                };
                ui.label(
                    RichText::new(format!(
                        "locked: {}",
                        self.controller.spec.settings.locks.len()
                    ))
                    .color(DIM),
                );
            });
    }

    fn continuity_section(&mut self, ui: &mut Ui) {
        egui::CollapsingHeader::new("Energy & tolerances")
            .default_open(true)
            .show(ui, |ui| {
                let s = self.controller.spec.settings.clone();
                let mut fairness = s.fairness;
                if tip(
                    ui.add(Slider::new(&mut fairness, 0.0..=1.0).text("Fairness")),
                    "0 = membrane (minimal area), 1 = thin plate (minimal bending)",
                )
                .changed()
                {
                    self.command(Command::SetFairness(fairness));
                }
                ui.horizontal(|ui| {
                    ui.colored_label(DIM, "membrane");
                    ui.colored_label(DIM, "thin plate");
                });
                let mut tol = s.fit_tolerance;
                if tip(
                    ui.add(
                        DragValue::new(&mut tol)
                            .speed(0.0001)
                            .range(1e-9..=1.0)
                            .prefix("fit tol "),
                    ),
                    "Maximum boundary / interior position deviation",
                )
                .changed()
                {
                    self.command(Command::SetFitTolerance(tol));
                }
                let mut ang = s.angle_tolerance_deg;
                if tip(
                    ui.add(
                        DragValue::new(&mut ang)
                            .speed(0.05)
                            .range(1e-6..=90.0)
                            .suffix(" °")
                            .prefix("G1 "),
                    ),
                    "G1 pass threshold (degrees)",
                )
                .changed()
                {
                    self.command(Command::SetAngleTolerance(ang));
                }
                let mut cur = s.curvature_tolerance;
                if tip(
                    ui.add(
                        DragValue::new(&mut cur)
                            .speed(0.001)
                            .range(1e-9..=100.0)
                            .prefix("G2 "),
                    ),
                    "G2 pass threshold on normal-curvature mismatch",
                )
                .changed()
                {
                    self.command(Command::SetCurvatureTolerance(cur));
                }
            });
    }

    fn projection_section(&mut self, ui: &mut Ui) {
        egui::CollapsingHeader::new("Project / Trim")
            .default_open(false)
            .show(ui, |ui| {
                let s = self.controller.spec.settings.clone();
                let mut mode = s.projection.mode.clone();
                ComboBox::from_id_salt("projection-mode")
                    .selected_text(mode.label())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut mode, ProjectionMode::None, "Off");
                        ui.selectable_value(&mut mode, ProjectionMode::Normal, "Normal projection");
                        ui.selectable_value(
                            &mut mode,
                            ProjectionMode::Directional {
                                direction: Vec3::new(0.0, 0.0, -1.0),
                            },
                            "Directional projection",
                        );
                    });
                if mode != s.projection.mode {
                    self.command(Command::SetProjectionMode(mode));
                }
                let mut apply = s.projection.apply_to_interior;
                if tip(
                    ui.checkbox(&mut apply, "Project interior constraints"),
                    "Project interior curves/points onto the target surface before solving",
                )
                .changed()
                {
                    self.command(Command::SetProjectionFlags {
                        apply_to_interior: apply,
                        use_as_trim: s.projection.use_as_trim,
                    });
                }
                let mut trim = s.projection.use_as_trim;
                if tip(
                    ui.checkbox(&mut trim, "Use projected curves as trim boundary"),
                    "Closed projected curves become parameter-space trim loops",
                )
                .changed()
                {
                    self.command(Command::SetProjectionFlags {
                        apply_to_interior: s.projection.apply_to_interior,
                        use_as_trim: trim,
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    if tip(
                        ui.button("Add trim rectangle"),
                        "Add a rectangular trim loop in parameter space",
                    )
                    .clicked()
                    {
                        self.command(Command::AddTrimRectangle);
                    }
                    if tip(ui.button("Clear trim"), "Remove all trim loops").clicked() {
                        self.command(Command::ClearTrim);
                    }
                });
                ui.label(RichText::new(format!("trim loops: {}", s.trim_loops.len())).color(DIM));
            });
    }

    fn analysis_section(&mut self, ui: &mut Ui) {
        egui::CollapsingHeader::new("Analysis")
            .default_open(true)
            .show(ui, |ui| {
                let a0 = self.controller.spec.settings.analysis.clone();
                let mut a = a0.clone();
                let mut changed = false;
                ui.horizontal_wrapped(|ui| {
                    changed |= tip(
                        ui.checkbox(&mut a.curvature_comb, "Curvature comb"),
                        "Draw normal-curvature combs on the boundary",
                    )
                    .changed();
                    changed |= tip(
                        ui.checkbox(&mut a.zebra, "Zebra"),
                        "Zebra isophotes for continuity inspection",
                    )
                    .changed();
                    changed |= tip(
                        ui.checkbox(&mut a.gaussian_map, "Gaussian map"),
                        "Colour the surface by Gaussian curvature",
                    )
                    .changed();
                });
                changed |= tip(
                    ui.add(Slider::new(&mut a.comb_scale, 0.0..=50.0).text("comb scale")),
                    "Curvature comb length multiplier",
                )
                .changed();
                if changed {
                    self.command(Command::SetAnalysis(a.clone()));
                    self.opts.show_comb = a.curvature_comb;
                    self.opts.comb_scale = a.comb_scale;
                    self.opts.shading = if a.zebra {
                        ShadingMode::Zebra
                    } else if a.gaussian_map {
                        ShadingMode::Gaussian
                    } else {
                        ShadingMode::Smooth
                    };
                    self.preview_dirty = true;
                }
                if let Some(r) = &self.controller.result {
                    ui.separator();
                    ui.label(RichText::new("Continuity deviation").strong());
                    Grid::new("continuity-report")
                        .num_columns(4)
                        .striped(true)
                        .show(ui, |ui| {
                            ui.label("edge");
                            ui.label("G0 mm");
                            ui.label("G1 °");
                            ui.label("G2");
                            ui.end_row();
                            for e in &r.edges {
                                let ok = e.pass_g0 && e.pass_g1 && e.pass_g2;
                                ui.colored_label(if ok { OK } else { BAD }, &e.name);
                                ui.label(format!("{:.2e}", e.g0_max));
                                ui.label(format!("{:.2}", e.g1_max_deg));
                                ui.label(format!("{:.2e}", e.g2_max));
                                ui.end_row();
                            }
                        });
                    ui.label(
                        RichText::new(format!(
                            "internal: C0 {} · C1 {} · C2 {} · min |J| {:.2e} · folds {}",
                            if r.internal.c0_pass { "pass" } else { "FAIL" },
                            if r.internal.c1_pass { "pass" } else { "FAIL" },
                            if r.internal.c2_pass { "pass" } else { "FAIL" },
                            r.internal.min_jacobian,
                            r.internal.fold_count
                        ))
                        .color(DIM),
                    );
                }
            });
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let st = self.controller.status();
        ui.horizontal_wrapped(|ui| {
            let (dot, tag, text) = if st.solving {
                (ACCENT, "solving", String::new())
            } else if let Some(e) = &st.error {
                (BAD, "error", e.clone())
            } else if st.pass {
                (
                    OK,
                    "ok",
                    format!(
                        "{:.1} ms · max {:.2e} · rms {:.2e} · {}x{}",
                        st.solve_ms, st.max_deviation, st.rms_deviation, st.spans_u, st.spans_v
                    ),
                )
            } else {
                (
                    ACCENT,
                    "check",
                    format!(
                        "{:.1} ms · max {:.2e} · rms {:.2e} · {}x{}",
                        st.solve_ms, st.max_deviation, st.rms_deviation, st.spans_u, st.spans_v
                    ),
                )
            };
            ui.colored_label(dot, format!("[{tag}]"));
            ui.label(text);
            if !st.warnings.is_empty() {
                let b = ui.link(format!("{} warning(s)", st.warnings.len()));
                if b.clicked() {
                    self.status_expanded = !self.status_expanded;
                }
            }
            ui.label(
                RichText::new(format!("· preview {:.0} ms", self.preview.render_ms)).color(DIM),
            );
        });
        if self.status_expanded && !st.warnings.is_empty() {
            for w in &st.warnings {
                ui.label(RichText::new(format!("• {w}")).color(DIM));
            }
        }
    }

    fn preview_ui(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Preview").strong());
            ui.separator();
            ComboBox::from_id_salt("shading")
                .selected_text(self.opts.shading.label())
                .show_ui(ui, |ui| {
                    for m in ShadingMode::ALL {
                        if ui
                            .selectable_value(&mut self.opts.shading, m, m.label())
                            .changed()
                        {
                            self.preview_dirty = true;
                        }
                    }
                });
            let mut overlay = self.opts.show_boundary;
            if tip(
                ui.checkbox(&mut overlay, "boundary"),
                "Overlay the patch boundary",
            )
            .changed()
            {
                self.opts.show_boundary = overlay;
                self.preview_dirty = true;
            }
            let mut iso = self.opts.show_isocurves;
            if tip(ui.checkbox(&mut iso, "isocurves"), "Overlay knot lines").changed() {
                self.opts.show_isocurves = iso;
                self.preview_dirty = true;
            }
            let mut trim = self.opts.trim;
            if tip(
                ui.checkbox(&mut trim, "trim"),
                "Show only the trimmed region",
            )
            .changed()
            {
                self.opts.trim = trim;
                self.preview_dirty = true;
            }
            if tip(ui.button("Iso"), "Isometric view").clicked() {
                self.set_view(-55.0, 28.0, 1.0);
            }
            if tip(ui.button("Front"), "Front view").clicked() {
                self.set_view(-90.0, 0.0, 1.0);
            }
            if tip(ui.button("Top"), "Top view").clicked() {
                self.set_view(-90.0, 89.0, 1.0);
            }
            if tip(ui.button("Fit"), "Reset zoom and pan").clicked() {
                self.opts.camera.zoom = 1.0;
                self.opts.camera.pan_x = 0.0;
                self.opts.camera.pan_y = 0.0;
                self.preview_dirty = true;
            }
        });
        let avail = ui.available_size();
        let tex = self.preview.texture_id();
        let img_size = self.preview.size();
        let aspect = img_size[0] as f32 / img_size[1] as f32;
        let mut size = egui::vec2(avail.x, avail.x / aspect);
        if size.y > avail.y {
            size = egui::vec2(avail.y * aspect, avail.y);
        }
        size = size.max(egui::vec2(64.0, 48.0));
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        ui.painter()
            .rect_filled(rect, 4.0, Color32::from_rgb(18, 20, 24));
        if let Some(id) = tex {
            ui.painter().image(
                id,
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "waiting for the first solve…",
                egui::FontId::proportional(14.0),
                DIM,
            );
        }
        // Orbit / pan / zoom.
        if resp.dragged() {
            let d = ui.input(|i| i.pointer.delta());
            let shift = ui.input(|i| i.modifiers.shift);
            if shift {
                self.opts.camera.pan_x += d.x as f64;
                self.opts.camera.pan_y += d.y as f64;
            } else {
                self.opts.camera.yaw_deg -= d.x as f64 * 0.6;
                self.opts.camera.pitch_deg =
                    (self.opts.camera.pitch_deg + d.y as f64 * 0.6).clamp(-89.0, 89.0);
            }
            self.preview_dirty = true;
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.01 {
                self.opts.camera.zoom =
                    (self.opts.camera.zoom * (scroll as f64 * 0.002).exp()).clamp(0.1, 20.0);
                self.preview_dirty = true;
            }
        }
        if resp.clicked() {
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                self.pick(pos, rect, img_size);
            }
        }
        ui.label(
            RichText::new(
                "drag to orbit · shift-drag to pan · scroll to zoom · click to select a CV or edge",
            )
            .color(DIM)
            .small(),
        );
    }

    fn set_view(&mut self, yaw: f64, pitch: f64, zoom: f64) {
        self.opts.camera = Camera {
            yaw_deg: yaw,
            pitch_deg: pitch,
            zoom,
            ..self.opts.camera
        };
        self.preview_dirty = true;
    }

    /// Pick the nearest CV (else boundary edge) under the cursor.
    fn pick(&mut self, pos: egui::Pos2, rect: egui::Rect, img_size: [usize; 2]) {
        let Some(r) = &self.controller.result else {
            return;
        };
        let sx = img_size[0] as f64 / rect.width() as f64;
        let sy = img_size[1] as f64 / rect.height() as f64;
        let px = (pos.x - rect.min.x) as f64 * sx;
        let py = (pos.y - rect.min.y) as f64 * sy;
        let proj =
            ScreenProjector::for_surface(&r.surface, &self.opts.camera, img_size[0], img_size[1]);
        let mut best_cv: Option<(f64, usize, usize)> = None;
        for i in 0..r.surface.nu() {
            for j in 0..r.surface.nv() {
                if let Some((x, y)) = proj.project(r.surface.control[i][j]) {
                    let d = ((x - px).powi(2) + (y - py).powi(2)).sqrt();
                    if d < 14.0 && best_cv.map(|b| d < b.0).unwrap_or(true) {
                        best_cv = Some((d, i, j));
                    }
                }
            }
        }
        if let Some((_, i, j)) = best_cv {
            self.controller.selected_cv = Some((i, j));
            return;
        }
        // Boundary edges: nearest sampled boundary point among the patch
        // sides (edge index is taken modulo the number of sides).
        let (u0, u1, v0, v1) = patch_core::boundary::surface_domain(&r.surface);
        let n_edges = self.controller.spec.edges.len().max(1);
        let mut best_edge: Option<(f64, usize)> = None;
        for side in 0..4usize {
            for n in 0..=32 {
                let t = n as f64 / 32.0;
                let p = match side {
                    0 => r.surface.eval(u0 + (u1 - u0) * t, v0),
                    1 => r.surface.eval(u1, v0 + (v1 - v0) * t),
                    2 => r.surface.eval(u1 - (u1 - u0) * t, v1),
                    _ => r.surface.eval(u0, v1 - (v1 - v0) * t),
                };
                if let Some((x, y)) = proj.project(p) {
                    let d = ((x - px).powi(2) + (y - py).powi(2)).sqrt();
                    if d < 18.0 && best_edge.map(|b| d < b.0).unwrap_or(true) {
                        best_edge = Some((d, side % n_edges));
                    }
                }
            }
        }
        if let Some((_, k)) = best_edge {
            self.controller.selected_edge = Some(k);
        }
    }

    /// Apply CLI startup overrides (demo, shading, overlays).
    pub fn apply_startup_options(
        &mut self,
        demo_name: Option<&str>,
        shading: Option<ShadingMode>,
        cv_net: bool,
        comb: bool,
    ) {
        if let Some(name) = demo_name {
            self.command(Command::LoadDemo(name.to_string()));
        }
        if let Some(s) = shading {
            self.opts.shading = s;
        }
        if cv_net {
            self.opts.show_cv_net = true;
        }
        if comb {
            self.opts.show_comb = true;
            self.opts.comb_scale = 0.4;
        }
        self.preview_dirty = true;
    }

    fn maybe_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot.clone() else {
            return;
        };
        self.frames += 1;
        // Give the workers a few frames to deliver the first solve/preview,
        // then capture exactly once.  Never depend on an exact frame number:
        // the app would hang forever if that frame was missed.
        // Wait for the first preview (which arrives after the solve), with a
        // hard frame cap so a failed solve can never hang the capture.
        let ready = self.preview.texture_id().is_some() || self.frames >= 900;
        if ready && !self.screenshot_sent {
            self.screenshot_sent = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        let shot = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = shot {
            let w = image.size[0];
            let h = image.size[1];
            let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
            for p in &image.pixels {
                ppm.extend_from_slice(&[p.r(), p.g(), p.b()]);
            }
            let _ = std::fs::write(&path, ppm);
            self.screenshot = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint();
    }
}

impl eframe::App for PatchApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ui(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headless_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        ctx
    }

    fn run_ui(app: &mut PatchApp, ctx: &egui::Context) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.ui(ctx));
    }

    fn temp_config() -> PathBuf {
        std::env::temp_dir().join(format!("smart-patch-ui-{}.json", std::process::id()))
    }

    #[test]
    fn headless_ui_runs_and_renders_a_preview() {
        let ctx = headless_ctx();
        let mut app = PatchApp::headless(temp_config());
        run_ui(&mut app, &ctx);
        assert!(
            app.preview.texture_id().is_some(),
            "no preview after first frame"
        );
        assert!(app.controller.result.is_some());
        run_ui(&mut app, &ctx);
    }

    #[test]
    fn every_control_updates_state_and_preview() {
        let ctx = headless_ctx();
        let mut app = PatchApp::headless(temp_config());
        app.controller.deterministic_history();
        run_ui(&mut app, &ctx);
        let mut seen = std::collections::HashSet::new();
        let cmds = vec![
            Command::SetAuto(true),
            Command::SetAuto(false),
            Command::SetDegree { u: 2, v: 2 },
            Command::SetSpans { u: 3, v: 3 },
            Command::AddSpan,
            Command::RemoveSpan,
            Command::RebuildKnots,
            Command::SetFairness(0.8),
            Command::SetFitTolerance(1e-2),
            Command::SetAngleTolerance(1.0),
            Command::SetCurvatureTolerance(1e-1),
            Command::SetContinuity {
                edge: 0,
                continuity: Continuity::G1,
            },
            Command::ToggleNaturalEdge { edge: 0 },
            Command::AddInteriorPoint {
                point: Vec3::new(1.0, 1.0, 0.4),
                hard: true,
            },
            Command::AddNeighbourFromEdge { edge: 0 },
            Command::SetReferenceCloud(Some(ReferenceCloud {
                points: vec![Vec3::new(1.0, 1.0, 0.4)],
                weight: 1.0,
            })),
            Command::LockSelected,
            Command::RelaxAll,
            Command::SetProjectionMode(ProjectionMode::Normal),
            Command::SetProjectionFlags {
                apply_to_interior: true,
                use_as_trim: false,
            },
            Command::AddTrimRectangle,
            Command::ClearTrim,
            Command::SetAnalysis(AnalysisOptions::default()),
            Command::Undo,
            Command::Redo,
            Command::Reset,
            Command::Apply,
            Command::Cancel,
            Command::ClearInterior,
            Command::ClearNeighbours,
        ];
        app.controller.selected_cv = Some((1, 1));
        for cmd in cmds {
            app.command(cmd);
            // UI code must cope with the new state every time.
            run_ui(&mut app, &ctx);
            seen.insert(app.controller.revision());
        }
        // Many distinct revisions -> the preview pipeline really updated.
        assert!(seen.len() > 5, "only {} distinct revisions", seen.len());
        assert_eq!(app.controller.preview_revision(), app.controller.revision());
    }

    #[test]
    fn picking_selects_nearest_cv() {
        let ctx = headless_ctx();
        let mut app = PatchApp::headless(temp_config());
        run_ui(&mut app, &ctx);
        let r = app.controller.result.clone().unwrap();
        let img = app.preview.size();
        let proj = ScreenProjector::for_surface(&r.surface, &app.opts.camera, img[0], img[1]);
        let target = (2usize, 2usize);
        let (x, y) = proj.project(r.surface.control[target.0][target.1]).unwrap();
        let rect =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(img[0] as f32, img[1] as f32));
        app.pick(egui::pos2(x as f32, y as f32), rect, img);
        assert_eq!(app.controller.selected_cv, Some(target));
    }
}
