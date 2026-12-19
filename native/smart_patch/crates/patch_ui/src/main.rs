//! Smart Patch popup entry point.
//!
//! `patch_ui` opens the always-on-top egui window by default.  `--headless`
//! runs the same UI code against an egui context without a window (used by CI
//! and the smoke tests), and `--screenshot FILE` captures the first rendered
//! frame to a PPM file.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod controller;
mod persist;
mod preview;

use std::path::PathBuf;

fn flag(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = flag(&args, "--config")
        .map(PathBuf::from)
        .unwrap_or_else(persist::config_path);
    if args.iter().any(|a| a == "--headless") {
        headless(&config);
        return Ok(());
    }
    let screenshot = flag(&args, "--screenshot").map(PathBuf::from);
    let demo = flag(&args, "--demo");
    let shading = flag(&args, "--shading");
    let cv_net = args.iter().any(|a| a == "--cv-net");
    let comb = args.iter().any(|a| a == "--comb");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 900.0])
            .with_min_inner_size([640.0, 480.0])
            .with_title("Smart Patch")
            // The popup must stay above the 3D viewport it edits.
            .with_always_on_top(),
        ..Default::default()
    };
    eframe::run_native(
        "Smart Patch",
        options,
        Box::new(move |cc| {
            let mut a = app::PatchApp::new(cc, config);
            let mode = match shading.as_deref() {
                Some("flat") => Some(patch_core::render::ShadingMode::Flat),
                Some("zebra") => Some(patch_core::render::ShadingMode::Zebra),
                Some("gaussian") => Some(patch_core::render::ShadingMode::Gaussian),
                Some("normals") => Some(patch_core::render::ShadingMode::Normals),
                Some("shaded") => Some(patch_core::render::ShadingMode::Smooth),
                _ => None,
            };
            a.apply_startup_options(demo.as_deref(), mode, cv_net, comb);
            if let Some(path) = screenshot {
                a = a.with_screenshot(path);
            }
            Ok(Box::new(a))
        }),
    )
}

/// Window-free smoke run: execute the real UI code and exercise every
/// controller command, then print a summary.  Exits non-zero on failure.
fn headless(config: &std::path::Path) {
    use app::PatchApp;
    use controller::Command;
    use patch_core::math::Vec3;
    use patch_core::spec::{AnalysisOptions, Continuity, ProjectionMode, ReferenceCloud};

    let ctx = egui::Context::default();
    let mut a = PatchApp::headless(config.to_path_buf());
    a.controller.deterministic_history();
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 900.0),
        )),
        ..Default::default()
    };
    for _ in 0..2 {
        let _ = ctx.run(input(), |ctx| a.ui(ctx));
    }
    assert!(
        a.controller.result.is_some(),
        "headless solve did not produce a result"
    );
    a.controller.selected_cv = Some((1, 1));
    let commands = vec![
        Command::SetAuto(true),
        Command::SetAuto(false),
        Command::SetDegree { u: 3, v: 3 },
        Command::SetSpans { u: 4, v: 4 },
        Command::AddSpan,
        Command::RemoveSpan,
        Command::RebuildKnots,
        Command::SetFairness(0.65),
        Command::SetFitTolerance(1e-3),
        Command::SetAngleTolerance(0.5),
        Command::SetCurvatureTolerance(1e-2),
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
    for cmd in commands {
        a.command(cmd);
        let _ = ctx.run(input(), |ctx| a.ui(ctx));
    }
    assert_eq!(
        a.controller.preview_revision(),
        a.controller.revision(),
        "preview did not catch up with the controller"
    );
    println!(
        "headless ok: {} commands, {} solves, preview revision {}",
        a.controller.revision(),
        a.controller.revision(),
        a.controller.preview_revision()
    );
}
