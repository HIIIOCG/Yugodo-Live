//! Headless helpers shared by the verify tool and the tests: device creation,
//! texture creation, readback and PNG output. The renderer has its own
//! device and does not need these.

use std::time::Duration;

pub struct Headless {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl Headless {
    /// A device with timestamp queries switched on when the adapter has them.
    /// Prefers DirectX 12 on Windows, like yugodo's window; `WGPU_BACKEND`
    /// overrides.
    pub fn new() -> Result<Headless, String> {
        let open = |backends: Option<wgpu::Backends>| -> Result<Headless, String> {
            let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
            if let Some(backends) = backends {
                descriptor.backends = backends;
            }
            let instance = wgpu::Instance::new(descriptor);
            let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: None,
                ..Default::default()
            }))
            .map_err(|e| format!("no usable GPU adapter: {e}"))?;
            let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("fx"),
                required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
                ..Default::default()
            }))
            .map_err(|e| format!("cannot open GPU device: {e}"))?;
            Ok(Headless { adapter, device, queue })
        };
        let preferred = (cfg!(windows) && std::env::var_os("WGPU_BACKEND").is_none())
            .then_some(wgpu::Backends::DX12);
        match preferred {
            Some(backends) => open(Some(backends)).or_else(|_| open(None)),
            None => open(None),
        }
    }

    pub fn describe(&self) -> String {
        let info = self.adapter.get_info();
        format!("{} ({:?}, driver {} {})", info.name, info.backend, info.driver, info.driver_info)
    }

    /// Block until the GPU has finished everything submitted so far.
    pub fn wait(&self) -> Result<(), String> {
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(30)),
            })
            .map(|_| ())
            .map_err(|e| format!("GPU did not finish: {e}"))
    }

    pub fn texture(
        &self,
        label: &str,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        usage: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    }

    /// Read back a 4-byte-per-pixel texture (needs `COPY_SRC`), tightly packed.
    pub fn read_rgba8(&self, texture: &wgpu::Texture) -> Result<Vec<u8>, String> {
        self.read_texture(texture)
    }

    /// Read back any single-plane colour texture (needs `COPY_SRC`), rows
    /// tightly packed, texels in the texture's own format.
    pub fn read_texture(&self, texture: &wgpu::Texture) -> Result<Vec<u8>, String> {
        let (width, height) = (texture.width(), texture.height());
        let texel = texture
            .format()
            .block_copy_size(None)
            .ok_or_else(|| format!("{:?} cannot be copied as one plane", texture.format()))?;
        let row = width * texel;
        let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fx readback"),
            size: u64::from(padded) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        let (sender, receiver) = std::sync::mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = sender.send(result);
        });
        self.wait()?;
        receiver
            .try_recv()
            .map_err(|_| "readback never completed".to_string())?
            .map_err(|e| format!("readback failed: {e}"))?;
        let mut out = Vec::with_capacity((row * height) as usize);
        {
            let data = buffer
                .slice(..)
                .get_mapped_range()
                .map_err(|e| format!("cannot map readback: {e}"))?;
            for data_row in data.chunks_exact(padded as usize).take(height as usize) {
                out.extend_from_slice(&data_row[..row as usize]);
            }
        }
        buffer.unmap();
        Ok(out)
    }
}

/// Write 8-bit RGBA (already sRGB-encoded) as a PNG.
pub fn write_png(path: &std::path::Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder.write_header().map_err(|e| format!("{}: {e}", path.display()))?;
    writer.write_image_data(rgba).map_err(|e| format!("{}: {e}", path.display()))
}
