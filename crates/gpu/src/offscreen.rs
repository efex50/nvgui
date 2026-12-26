//! Başsız (headless) çizim hedefi ve sıkışık RGBA8 readback.

use std::sync::mpsc;
use std::time::Duration;

use nvgui_core::geometry::Size;

use crate::{GpuError, WgpuRenderer};

const READBACK_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Offscreen {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    size: Size,
    format: wgpu::TextureFormat,
}

impl Offscreen {
    pub fn new(renderer: &WgpuRenderer, size: Size) -> Result<Self, GpuError> {
        if renderer.is_device_lost() {
            return Err(GpuError::DeviceLost);
        }
        if size.width == 0 || size.height == 0 {
            return Err(GpuError::InvalidLayout(
                "offscreen boyutu sıfır olamaz".to_owned(),
            ));
        }
        let max_dim = renderer.max_texture_dimension_2d();
        if size.width > max_dim || size.height > max_dim {
            return Err(GpuError::TooLarge(size));
        }

        let format = renderer.format();
        let texture = renderer.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("nvgui offscreen"),
            size: wgpu::Extent3d {
                width: size.width,
                height: size.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(Self {
            texture,
            view,
            size,
            format,
        })
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Texture içeriğini sıkışık RGBA8 (`width * height * 4` bayt) olarak okur.
    pub fn read_rgba(&self, renderer: &WgpuRenderer) -> Result<Vec<u8>, GpuError> {
        let len = (self.size.width as usize)
            .checked_mul(self.size.height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(GpuError::TooLarge(self.size))?;
        let mut out = vec![0; len];
        self.read_into(renderer, &mut out)?;
        if matches!(
            self.format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        ) {
            for px in out.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
        }
        Ok(out)
    }

    /// Texture'ı kendi biçiminde, satır dolgusu olmadan `out`'a okur.
    pub fn read_into(&self, renderer: &WgpuRenderer, out: &mut [u8]) -> Result<(), GpuError> {
        if renderer.is_device_lost() {
            return Err(GpuError::DeviceLost);
        }
        let width = self.size.width;
        let height = self.size.height;
        let unpadded_bpr = width.checked_mul(4).ok_or(GpuError::TooLarge(self.size))?;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let buf_size = u64::from(padded_bpr)
            .checked_mul(u64::from(height))
            .ok_or(GpuError::TooLarge(self.size))?;

        let device = renderer.device();
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nvgui readback"),
            size: buf_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("nvgui readback encoder"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        renderer.queue().submit(Some(encoder.finish()));

        let slice = staging.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });

        match device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(READBACK_TIMEOUT),
        }) {
            Ok(_) => {}
            Err(_) => {
                if renderer.is_device_lost() {
                    return Err(GpuError::DeviceLost);
                }
                return Err(GpuError::DeviceLost);
            }
        }

        match rx.recv_timeout(READBACK_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(_)) | Err(_) => return Err(GpuError::DeviceLost),
        }

        let mapped = slice.get_mapped_range().map_err(|_| GpuError::DeviceLost)?;
        let row = unpadded_bpr as usize;
        if out.len() != row * height as usize {
            return Err(GpuError::InvalidLayout(
                "readback hedefinin boyutu yanlış".to_owned(),
            ));
        }
        for (dst, src) in out
            .chunks_exact_mut(row)
            .zip(mapped.chunks_exact(padded_bpr as usize))
        {
            dst.copy_from_slice(&src[..row]);
        }
        drop(mapped);
        staging.unmap();
        Ok(())
    }
}
