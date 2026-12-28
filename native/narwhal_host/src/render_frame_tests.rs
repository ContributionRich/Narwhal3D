// SPDX-License-Identifier: GPL-3.0-or-later
//! What a frame with many solids needs (#1264); its time is measured by
//! `cargo bench --bench frame_time`.
use super::*;

/// The device takes buffers as large as the adapter does: the triangles of 2,000 solids can
/// be more than wgpu's default of 256 MB, and drawing them ended the app.
#[test]
fn large_buffers_are_allowed_where_the_adapter_has_them() {
    let Ok(dev) = Gpu::new(None, Gpu::instance()) else {
        eprintln!("no graphics adapter: skipped");
        return;
    };
    let limit = dev.device.limits().max_buffer_size;
    assert_eq!(limit, dev.adapter().limits().max_buffer_size);
    let size = limit.min(300 << 20);
    let _buffer = dev.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::VERTEX,
        mapped_at_creation: false,
    });
    assert_eq!(dev.errors().count(), 0, "{size} bytes");
}
