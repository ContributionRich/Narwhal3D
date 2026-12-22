// SPDX-License-Identifier: GPL-3.0-or-later
//! GPU memory across repeated toolbar flyout opens. MEASURED 2026-12-22 (parity run
//! nw-anchor2560/run3, toolbars/left_toolbar): the host panicked with `wgpu error: Out
//! of Memory` after the hover sweep and the flyout hold. Every open, hover and close
//! here paints the real chrome; the device's allocations must not grow with them.
use super::tests::app;
use crate::render::{Gpu, Offscreen, UI_FORMAT};
use crate::ui::Overlay;
use narwhal_host_chrome::Target;

const W: u32 = 1280;
const H: u32 = 800;

fn allocated(gpu: &Gpu) -> Option<u64> {
    gpu.device
        .generate_allocator_report()
        .map(|r| r.total_allocated_bytes)
}

#[test]
fn repeated_flyout_opens_keep_gpu_memory_bounded() {
    let gpu = match Gpu::new(None, Gpu::instance()) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("{e}: skipped");
            return;
        }
    };
    if allocated(&gpu).is_none() {
        eprintln!("adapter has no allocator report: skipped");
        return;
    }
    let mut overlay = Overlay::new(&gpu, UI_FORMAT).unwrap();
    let mut a = app();
    a.width = W;
    a.enable_chrome().unwrap();
    a.resize(W, H);
    overlay.register_icons(&gpu, &mut a.hud);
    let target = Offscreen::new(&gpu, W, H);
    let mut paint = |a: &mut super::App| {
        overlay
            .paint(&gpu, &mut a.hud, &target.ui_view, W, H)
            .unwrap();
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    };
    paint(&mut a);
    let centre = |a: &super::App, t: &Target| {
        let r = a.hud.chrome.as_ref()?.frame().rect_of(t)?;
        Some(((r[0] + r[2]) / 2.0, H as f64 - (r[1] + r[3]) / 2.0))
    };
    let mut opened = 0;
    let mut round = |a: &mut super::App, opened: &mut usize| {
        for i in 0..64 {
            let Some((x, y)) = centre(a, &Target::ToolFlyout(i)) else {
                continue;
            };
            a.cursor(x, y);
            paint(a);
            a.click(x, y);
            a.release(x, y);
            paint(a);
            if a.hud.chrome.as_ref().unwrap().open_flyout().is_none() {
                continue;
            }
            *opened += 1;
            for k in 0..4 {
                if let Some((fx, fy)) = centre(a, &Target::FlyoutItem(k)) {
                    a.cursor(fx, fy);
                    paint(a);
                }
            }
            a.key(narwhal_ui_core::routing::Key::Esc, 0, "\u{1b}");
            a.cursor(W as f64 / 2.0, H as f64 / 2.0);
            paint(a);
        }
    };
    round(&mut a, &mut opened);
    round(&mut a, &mut opened);
    let warm = allocated(&gpu).unwrap();
    for _ in 0..8 {
        round(&mut a, &mut opened);
    }
    let after = allocated(&gpu).unwrap();
    eprintln!("flyout opens {opened}: GPU allocated {warm} -> {after} bytes");
    assert!(opened >= 10, "flyouts opened: {opened}");
    assert!(
        after <= warm + 4 * 1024 * 1024,
        "GPU memory grew from {warm} to {after} bytes over {opened} flyout opens"
    );
}
