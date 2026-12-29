//! `ImageKey -> wgpu::Texture` önbelleği, yerleşim doğrulama ve damage yükleme.

use std::collections::HashMap;

use nvgui_core::frame::{AlphaMode, CpuFrame, DmabufFrame, PixelFormat, PixelLayout};
use nvgui_core::geometry::{PixelRect, Size};
use nvgui_core::id::{ImageKey, SurfaceRef};

use crate::{GpuError, dmabuf};

pub(crate) struct CachedTexture {
    pub(crate) texture: wgpu::Texture,
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) layout: PixelLayout,
    pub(crate) seq: u64,
}

impl CachedTexture {
    pub(crate) fn alpha_mode_value(&self) -> f32 {
        match (self.layout.format, self.layout.alpha) {
            (PixelFormat::Rgbx8 | PixelFormat::Bgrx8, _) | (_, AlphaMode::Opaque) => 0.0,
            (_, AlphaMode::Straight) => 1.0,
            (_, AlphaMode::Premultiplied) => 2.0,
        }
    }
}

#[derive(Default)]
pub(crate) struct TextureCache {
    entries: HashMap<ImageKey, CachedTexture>,
    scratch: Vec<u8>,
    fences: dmabuf::FenceThread,
}

impl TextureCache {
    pub(crate) fn get(&self, key: &ImageKey) -> Option<&CachedTexture> {
        self.entries.get(key)
    }

    pub(crate) fn release(&mut self, surface: SurfaceRef) {
        self.entries.retain(|key, _| key.owner != surface);
    }

    /// `from` görüntülerini `to`ya verir; `to`nun eskileri bırakılır.
    pub(crate) fn rekey(&mut self, from: SurfaceRef, to: SurfaceRef) {
        self.release(to);
        let moved: Vec<_> = self
            .entries
            .extract_if(|key, _| key.owner == from)
            .collect();
        self.entries.extend(
            moved
                .into_iter()
                .map(|(key, texture)| (ImageKey { owner: to, ..key }, texture)),
        );
    }

    pub(crate) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        max_dim: u32,
        frame: &CpuFrame,
    ) -> Result<(), GpuError> {
        validate_layout(frame.layout, frame.pixels.len(), max_dim)?;

        if let Some(existing) = self.entries.get(&frame.key)
            && frame.seq <= existing.seq
        {
            return Ok(());
        }

        if self.ensure_texture(device, tex_bgl, sampler, frame.key, frame.layout, frame.seq) {
            write_region(
                queue,
                &self.entries[&frame.key].texture,
                &frame.pixels,
                frame.layout,
                PixelRect {
                    x: 0,
                    y: 0,
                    width: frame.layout.width,
                    height: frame.layout.height,
                },
                &mut self.scratch,
            );
            return Ok(());
        }

        let entry = self.entries.get(&frame.key).expect("ensure_texture ekledi");
        for &rect in &frame.damage {
            if let Some(clipped) = clip_damage(rect, frame.layout.width, frame.layout.height) {
                write_region(
                    queue,
                    &entry.texture,
                    &frame.pixels,
                    frame.layout,
                    clipped,
                    &mut self.scratch,
                );
            }
        }
        Ok(())
    }

    pub(crate) fn upload_dmabuf(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        max_dim: u32,
        frame: &DmabufFrame,
    ) -> Result<(), GpuError> {
        let layout = frame.image.layout;
        validate_geometry(layout, max_dim)?;
        if self
            .entries
            .get(&frame.key)
            .is_some_and(|e| frame.seq <= e.seq)
        {
            return Ok(());
        }
        if self.ensure_texture(device, tex_bgl, sampler, frame.key, layout, frame.seq) {
            tracing::debug!(key = ?frame.key, ?layout, modifier = frame.image.modifier, "ilk DMA-BUF karesi");
        }
        dmabuf::copy_into(
            device,
            queue,
            &mut self.fences,
            &frame.image,
            frame.lease.clone(),
            &self.entries[&frame.key].texture,
            max_dim,
        )
    }

    /// Girdiyi yeni kareye hazırlar; texture yeniden yaratıldıysa `true`.
    fn ensure_texture(
        &mut self,
        device: &wgpu::Device,
        tex_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        key: ImageKey,
        layout: PixelLayout,
        seq: u64,
    ) -> bool {
        if let Some(entry) = self.entries.get_mut(&key)
            && entry.layout.width == layout.width
            && entry.layout.height == layout.height
            && entry.layout.format == layout.format
        {
            entry.seq = seq;
            entry.layout = layout;
            return false;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("nvgui surface image"),
            size: wgpu::Extent3d {
                width: layout.width,
                height: layout.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu_format(layout.format),
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nvgui surface image bg"),
            layout: tex_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        self.entries.insert(
            key,
            CachedTexture {
                texture,
                bind_group,
                layout,
                seq,
            },
        );
        true
    }
}

pub(crate) fn wgpu_format(format: PixelFormat) -> wgpu::TextureFormat {
    match format {
        PixelFormat::Rgba8 | PixelFormat::Rgbx8 => wgpu::TextureFormat::Rgba8Unorm,
        PixelFormat::Bgra8 | PixelFormat::Bgrx8 => wgpu::TextureFormat::Bgra8Unorm,
    }
}

/// Boyut ve stride'ı doğrular, `stride * height` döner.
pub(crate) fn validate_geometry(layout: PixelLayout, max_dim: u32) -> Result<u64, GpuError> {
    if layout.width == 0 || layout.height == 0 {
        return Err(GpuError::InvalidLayout(
            "görüntü boyutu sıfır olamaz".to_owned(),
        ));
    }
    if layout.width > max_dim || layout.height > max_dim {
        return Err(GpuError::TooLarge(Size {
            width: layout.width,
            height: layout.height,
        }));
    }
    let min_stride = layout
        .width
        .checked_mul(4)
        .ok_or_else(|| GpuError::InvalidLayout("stride hesabı taştı".to_owned()))?;
    if layout.stride < min_stride {
        return Err(GpuError::InvalidLayout(format!(
            "stride ({}) < width * 4 ({min_stride})",
            layout.stride
        )));
    }
    u64::from(layout.stride)
        .checked_mul(u64::from(layout.height))
        .ok_or_else(|| GpuError::InvalidLayout("stride * height taştı".to_owned()))
}

pub(crate) fn validate_layout(
    layout: PixelLayout,
    pixel_len: usize,
    max_dim: u32,
) -> Result<(), GpuError> {
    let needed = usize::try_from(validate_geometry(layout, max_dim)?)
        .ok()
        .ok_or_else(|| GpuError::InvalidLayout("stride * height taştı".to_owned()))?;
    if pixel_len < needed {
        return Err(GpuError::InvalidLayout(format!(
            "piksel verisi kısa: {} < {needed}",
            pixel_len
        )));
    }
    Ok(())
}

fn clip_damage(rect: PixelRect, width: u32, height: u32) -> Option<PixelRect> {
    if rect.width == 0 || rect.height == 0 || rect.x >= width || rect.y >= height {
        return None;
    }
    let max_w = width - rect.x;
    let max_h = height - rect.y;
    let w = rect.width.min(max_w);
    let h = rect.height.min(max_h);
    (w > 0 && h > 0).then_some(PixelRect {
        x: rect.x,
        y: rect.y,
        width: w,
        height: h,
    })
}

fn write_region(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    pixels: &[u8],
    layout: PixelLayout,
    rect: PixelRect,
    scratch: &mut Vec<u8>,
) {
    let row_bytes = rect.width as usize * 4;
    let stride = layout.stride as usize;

    // 4 bayta hizalı stride doğrudan dilimle yüklenebilir; aksi halde satırlar sıkıştırılır.
    if stride.is_multiple_of(4) {
        let start = rect.y as usize * stride + rect.x as usize * 4;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: rect.x,
                    y: rect.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &pixels[start..],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(layout.stride),
                rows_per_image: Some(rect.height),
            },
            wgpu::Extent3d {
                width: rect.width,
                height: rect.height,
                depth_or_array_layers: 1,
            },
        );
    } else {
        scratch.clear();
        scratch.reserve(row_bytes * rect.height as usize);
        for dy in 0..rect.height as usize {
            let src = (rect.y as usize + dy) * stride + rect.x as usize * 4;
            scratch.extend_from_slice(&pixels[src..src + row_bytes]);
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: rect.x,
                    y: rect.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            scratch,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(rect.width * 4),
                rows_per_image: Some(rect.height),
            },
            wgpu::Extent3d {
                width: rect.width,
                height: rect.height,
                depth_or_array_layers: 1,
            },
        );
    }
}
