//! Headless rendering: a device with no window or surface, a render-to-texture target
//! and a read-back. Used by tests, screenshots and AI/automation captures.

use crate::fonts::FontSet;
use crate::image::RgbaImage;
use crate::ops::PaintList;
use crate::painter::{PaintError, PaintStats, Painter, OFFSCREEN_FORMAT};

pub struct OffscreenGpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_info: wgpu::AdapterInfo,
}

impl OffscreenGpu {
    /// Any adapter, no surface. Backends follow `WGPU_BACKEND` when set.
    pub fn new() -> Result<Self, PaintError> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|e| PaintError::Gpu(format!("no GPU adapter: {e}")))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("ui-paint offscreen"),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| PaintError::Gpu(format!("no GPU device: {e}")))?;
        // wgpu's default handler panics on any uncaptured error (MEASURED: "Out of
        // Memory" on a full GPU); log it and keep going.
        device.on_uncaptured_error(std::sync::Arc::new(|e| {
            eprintln!("[ui-paint] GPU error (continuing): {e}");
        }));
        Ok(Self {
            adapter_info: adapter.get_info(),
            device,
            queue,
        })
    }

    /// A painter for offscreen targets on this device.
    pub fn painter(&self, fonts: FontSet) -> Painter {
        Painter::new(&self.device, &self.queue, OFFSCREEN_FORMAT, fonts)
    }

    /// Paint `list` into a fresh texture cleared to `clear` and read it back.
    pub fn render(
        &self,
        painter: &mut Painter,
        list: &PaintList,
        clear: [f64; 4],
    ) -> Result<(RgbaImage, PaintStats), PaintError> {
        let (width, height) = (list.width, list.height);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui-paint target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: OFFSCREEN_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let stats = painter.paint(
            &self.device,
            &self.queue,
            &mut encoder,
            &view,
            list,
            Some(clear),
        )?;
        let row = width * 4;
        let padded = row.div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui-paint readback"),
            size: (padded * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| PaintError::Gpu(format!("poll: {e}")))?;
        let data = slice
            .get_mapped_range()
            .map_err(|e| PaintError::Gpu(format!("map: {e:?}")))?;
        let mut pixels = Vec::with_capacity((row * height) as usize);
        for y in 0..height {
            let s = (y * padded) as usize;
            pixels.extend_from_slice(&data[s..s + row as usize]);
        }
        Ok((
            RgbaImage {
                width,
                height,
                pixels,
            },
            stats,
        ))
    }
}
