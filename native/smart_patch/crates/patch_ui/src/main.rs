//! Headless smoke driver for the host-neutral Smart Patch UI layer.
//!
//! The popup itself is rendered by the application's own UI layer.  This
//! binary exercises the controller state machine, every popup command and
//! the latest-only preview worker without opening a window.

use std::time::{Duration, Instant};

use patch_core::demo;
use patch_core::math::Vec3;
use patch_core::render::RenderOptions;
use patch_core::spec::{AnalysisOptions, Continuity, ProjectionMode, ReferenceCloud};
use patch_ui::controller::{Command, PatchController};
use patch_ui::preview::PreviewWorker;

fn wait_for_solve(controller: &mut PatchController) {
    let start = Instant::now();
    while controller.is_solving() && start.elapsed() < Duration::from_secs(10) {
        controller.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!controller.is_solving(), "worker solve did not finish");
}

fn main() {
    let mut controller = PatchController::with_worker(demo::four_sided());
    controller.deterministic_history();
    wait_for_solve(&mut controller);
    assert!(
        controller.result.is_some(),
        "headless solve did not produce a result"
    );
    controller.selected_cv = Some((1, 1));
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
        controller.apply(cmd);
        wait_for_solve(&mut controller);
    }
    let result = controller
        .result
        .clone()
        .expect("controller has a solved result");
    let mut preview = PreviewWorker::spawn();
    preview.submit(controller.revision(), result, RenderOptions::default());
    let start = Instant::now();
    let frame = loop {
        if let Some(frame) = preview.try_latest() {
            break frame;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "preview worker did not finish"
        );
        std::thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(frame.revision, controller.revision());
    assert!(frame.image.width > 0 && frame.image.height > 0);
    controller.mark_preview_rendered();
    assert_eq!(
        controller.preview_revision(),
        controller.revision(),
        "preview did not catch up with the controller"
    );
    println!(
        "headless ok: {} commands, preview revision {} ({}x{})",
        controller.revision(),
        controller.preview_revision(),
        frame.image.width,
        frame.image.height
    );
}
