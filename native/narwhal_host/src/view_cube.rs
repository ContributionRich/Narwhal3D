// SPDX-License-Identifier: GPL-3.0-or-later
//! Thin native view-cube ABI adapter. Coordinates are authored by ui_core in the
//! whole frame's bottom-up space; no host geometry or label layout is synthesized.
use crate::camera::Camera;
use narwhal_ui_core::{view_cube as core, view_cube_ffi as abi};
use narwhal_ui_paint_wgpu::{decode_v4, PaintList};
use std::sync::Mutex;

// ABI 1 has a process-wide option. Scope it to this App's snapshot and restore the
// prior value, including error paths, so independent headless Apps stay isolated.
static ABI: Mutex<()> = Mutex::new(());
struct Enabled(u32);
impl Drop for Enabled {
    fn drop(&mut self) {
        abi::narwhal_ui_view_cube_set_enabled(self.0);
    }
}
fn with_option<T>(enabled: bool, f: impl FnOnce() -> T) -> T {
    let _lock = ABI.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = Enabled(abi::narwhal_ui_view_cube_set_enabled(u32::from(enabled)));
    f()
}
#[derive(Clone, Debug)]
pub struct Cube {
    pub rotation: [f64; 4],
    pub box_: [f64; 3],
    pub region: [u32; 2],
    pub hover: [u32; 3],
    pub enabled: bool,
}
impl Cube {
    pub fn new(cam: &Camera, region: [u32; 2], scale: f64, enabled: bool) -> Option<Self> {
        // The native title is at the upper left; reserve a title-height strip at
        // the top right as ui_core's corner-button boundary (OURS host placement).
        let b = core::box_for_region(cam.width, [0.0, cam.height - 20.0 * scale, 0.0, 0.0], scale)?;
        Some(Self {
            rotation: cam.rotation,
            box_: [
                cam.x0 + b[0],
                region[1] as f64 - cam.y0 - cam.height + b[1],
                b[2],
            ],
            region,
            hover: [core::NO_FACE, 0, 0],
            enabled,
        })
    }
    pub fn hit(&self, x: f64, y: f64) -> Option<abi::ViewCubeHitOut> {
        with_option(self.enabled, || {
            let mut out = abi::ViewCubeHitOut::default();
            // SAFETY: aligned live arrays and a disjoint output of the exact ABI size.
            let status = unsafe {
                abi::narwhal_ui_view_cube_hit(
                    self.rotation.as_ptr(),
                    self.box_.as_ptr(),
                    x,
                    self.region[1] as f64 - y,
                    &mut out,
                    std::mem::size_of_val(&out),
                )
            };
            (status == 0 && out.face != core::NO_FACE).then_some(out)
        })
    }
    pub fn bytes(&self) -> Result<Vec<u8>, String> {
        with_option(self.enabled, || {
            let colors = core::ViewCubeColors::for_theme(crate::ui::theme());
            let input = abi::NarwhalViewCubeDrawInput {
                quat: self.rotation,
                box_: self.box_,
                region: self.region,
                hover: self.hover,
                font_id: 0,
                font_size: core::VIEW_CUBE_FONT,
                colors: abi::NarwhalViewCubeColors {
                    face_fill: colors.face_fill,
                    edge: colors.edge,
                    text: colors.text,
                    hover: colors.hover,
                },
                reserved: [0; 2],
            };
            let mut needed = 0;
            // SAFETY: disjoint valid input, length and output buffers, exact ABI size.
            let status = unsafe {
                abi::narwhal_ui_view_cube_draw(
                    &input,
                    std::mem::size_of_val(&input),
                    std::ptr::null_mut(),
                    0,
                    &mut needed,
                )
            };
            if status != 3 || needed > 1_048_576 {
                return Err(format!("view cube sizing: {status}"));
            }
            let mut bytes = vec![0; needed];
            let status = unsafe {
                abi::narwhal_ui_view_cube_draw(
                    &input,
                    std::mem::size_of_val(&input),
                    bytes.as_mut_ptr(),
                    bytes.len(),
                    &mut needed,
                )
            };
            if status != 0 || needed != bytes.len() {
                return Err(format!("view cube draw: {status}"));
            }
            Ok(bytes)
        })
    }
    pub fn list(&self) -> Result<PaintList, String> {
        decode_v4(&self.bytes()?).map_err(|e| format!("view cube decode: {e:?}"))
    }
}
