//! Raf (shelf) paketlemeli çift glyph atlas'ı: R8 maske ve RGBA renkli emoji.
//! Atlas dolunca önce büyütülür; üst sınıra gelince LRU girdileri temizlenip yeniden paketlenir.

use std::collections::HashMap;

use cosmic_text::CacheKey;

const INITIAL_ATLAS_SIZE: u32 = 512;
const MAX_MASK_ATLAS_SIZE: u32 = 4096;
const MAX_COLOR_ATLAS_SIZE: u32 = 2048;
const PADDING: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AtlasKind {
    Mask,
    Color,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GlyphEntry {
    pub(crate) kind: AtlasKind,
    pub(crate) atlas_x: u32,
    pub(crate) atlas_y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) left: i32,
    pub(crate) top: i32,
    last_used: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GlyphBitmap {
    pub(crate) kind: AtlasKind,
    pub(crate) atlas_x: u32,
    pub(crate) atlas_y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) left: i32,
    pub(crate) top: i32,
}

impl From<GlyphEntry> for GlyphBitmap {
    fn from(e: GlyphEntry) -> Self {
        Self {
            kind: e.kind,
            atlas_x: e.atlas_x,
            atlas_y: e.atlas_y,
            width: e.width,
            height: e.height,
            left: e.left,
            top: e.top,
        }
    }
}

struct AtlasPage {
    label: &'static str,
    format: wgpu::TextureFormat,
    bpp: u32,
    size: u32,
    max_size: u32,
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    shadow: Vec<u8>,
    cursor_x: u32,
    cursor_y: u32,
    shelf_h: u32,
    entries: HashMap<CacheKey, GlyphEntry>,
}

impl AtlasPage {
    #[allow(clippy::too_many_arguments)]
    fn new(
        device: &wgpu::Device,
        tex_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        label: &'static str,
        format: wgpu::TextureFormat,
        bpp: u32,
        size: u32,
        max_size: u32,
    ) -> Self {
        let (texture, bind_group) = create_gpu_page(device, tex_bgl, sampler, label, format, size);
        let shadow = vec![0u8; (size * size * bpp) as usize];
        Self {
            label,
            format,
            bpp,
            size,
            max_size,
            texture,
            bind_group,
            shadow,
            cursor_x: PADDING,
            cursor_y: PADDING,
            shelf_h: 0,
            entries: HashMap::new(),
        }
    }

    fn try_alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        if w == 0 || h == 0 {
            return None;
        }
        let pw = w.checked_add(PADDING)?;
        let ph = h.checked_add(PADDING)?;
        if pw + PADDING > self.size || ph + PADDING > self.size {
            return None;
        }

        if self.cursor_x + pw > self.size {
            self.cursor_x = PADDING;
            self.cursor_y += self.shelf_h + PADDING;
            self.shelf_h = 0;
        }
        if self.cursor_y + ph > self.size {
            return None;
        }
        let x = self.cursor_x;
        let y = self.cursor_y;
        self.cursor_x += pw;
        self.shelf_h = self.shelf_h.max(h);
        Some((x, y))
    }

    fn write_shadow(&mut self, x: u32, y: u32, w: u32, h: u32, data: &[u8]) {
        let row_bytes = (w * self.bpp) as usize;
        let stride = (self.size * self.bpp) as usize;
        for row in 0..h as usize {
            let dst = (y as usize + row) * stride + (x * self.bpp) as usize;
            let src = row * row_bytes;
            self.shadow[dst..dst + row_bytes].copy_from_slice(&data[src..src + row_bytes]);
        }
    }

    fn upload_rect(&self, queue: &wgpu::Queue, x: u32, y: u32, w: u32, h: u32, data: &[u8]) {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * self.bpp),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
    }

    fn upload_full(&self, queue: &wgpu::Queue) {
        self.upload_rect(queue, 0, 0, self.size, self.size, &self.shadow);
    }

    fn grow(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
    ) -> bool {
        let next = self.size.saturating_mul(2).min(self.max_size);
        if next <= self.size {
            return false;
        }
        let old_size = self.size;
        let old_stride = (old_size * self.bpp) as usize;
        let new_stride = (next * self.bpp) as usize;
        let mut new_shadow = vec![0u8; (next * next * self.bpp) as usize];
        for row in 0..old_size as usize {
            let src = row * old_stride;
            let dst = row * new_stride;
            new_shadow[dst..dst + old_stride].copy_from_slice(&self.shadow[src..src + old_stride]);
        }

        let (texture, bind_group) =
            create_gpu_page(device, tex_bgl, sampler, self.label, self.format, next);
        self.size = next;
        self.shadow = new_shadow;
        self.texture = texture;
        self.bind_group = bind_group;
        // Önceki tüm girdi piksel koordinatları geçerliliğini korur; yalnızca üst satır genişler.
        self.upload_full(queue);
        true
    }

    /// LRU tahliyesi ve yeniden paketleme. En azından `current_frame` içindeki girdiler korunmaya çalışılır.
    fn compact_lru(&mut self, queue: &wgpu::Queue, current_frame: u64, need_w: u32, need_h: u32) {
        let old_size = self.size;
        let old_stride = (old_size * self.bpp) as usize;
        let old_shadow = std::mem::take(&mut self.shadow);
        let mut items: Vec<(CacheKey, GlyphEntry)> = self.entries.drain().collect();
        // En yeni kullanılanlar önce yerleştirilir.
        items.sort_by_key(|item| std::cmp::Reverse(item.1.last_used));

        self.shadow = vec![0u8; (self.size * self.size * self.bpp) as usize];
        self.cursor_x = PADDING;
        self.cursor_y = PADDING;
        self.shelf_h = 0;

        // Yeni glif için yer ayırma şansını garantilemek amacıyla eski kare girdileri gerekirse atılır.
        let reserve_h = need_h + PADDING * 2;
        let can_keep_current = need_w + PADDING * 2 <= self.size && reserve_h <= self.size;

        for (key, mut entry) in items {
            if entry.last_used < current_frame && can_keep_current {
                continue;
            }
            let Some((nx, ny)) = self.try_alloc(entry.width, entry.height) else {
                continue;
            };
            let row_bytes = (entry.width * self.bpp) as usize;
            for row in 0..entry.height as usize {
                let src = (entry.atlas_y as usize + row) * old_stride
                    + (entry.atlas_x * self.bpp) as usize;
                let dst = (ny as usize + row) * old_stride + (nx * self.bpp) as usize;
                self.shadow[dst..dst + row_bytes]
                    .copy_from_slice(&old_shadow[src..src + row_bytes]);
            }
            entry.atlas_x = nx;
            entry.atlas_y = ny;
            self.entries.insert(key, entry);
        }

        self.upload_full(queue);
    }

    fn clear(&mut self, queue: &wgpu::Queue) {
        self.entries.clear();
        self.shadow.fill(0);
        self.cursor_x = PADDING;
        self.cursor_y = PADDING;
        self.shelf_h = 0;
        self.upload_full(queue);
    }
}

fn create_gpu_page(
    device: &wgpu::Device,
    tex_bgl: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    label: &'static str,
    format: wgpu::TextureFormat,
    size: u32,
) -> (wgpu::Texture, wgpu::BindGroup) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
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
    (texture, bind_group)
}

pub(crate) struct GlyphAtlas {
    mask: AtlasPage,
    color: AtlasPage,
    /// Yeniden paketleme/tahliye veya temizleme olduğunda artar (büyütmede artmaz).
    evict_gen: u64,
    frame: u64,
}

impl GlyphAtlas {
    pub(crate) fn new(
        device: &wgpu::Device,
        tex_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        max_texture_dim: u32,
    ) -> Self {
        let mask_max = MAX_MASK_ATLAS_SIZE
            .min(max_texture_dim)
            .max(INITIAL_ATLAS_SIZE.min(max_texture_dim));
        let color_max = MAX_COLOR_ATLAS_SIZE
            .min(max_texture_dim)
            .max(INITIAL_ATLAS_SIZE.min(max_texture_dim));
        let mask_init = INITIAL_ATLAS_SIZE.min(mask_max);
        let color_init = INITIAL_ATLAS_SIZE.min(color_max);
        Self {
            mask: AtlasPage::new(
                device,
                tex_bgl,
                sampler,
                "nvgui glyph mask atlas",
                wgpu::TextureFormat::R8Unorm,
                1,
                mask_init,
                mask_max,
            ),
            color: AtlasPage::new(
                device,
                tex_bgl,
                sampler,
                "nvgui glyph color atlas",
                wgpu::TextureFormat::Rgba8Unorm,
                4,
                color_init,
                color_max,
            ),
            evict_gen: 0,
            frame: 1,
        }
    }

    pub(crate) fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        if self.frame == 0 {
            self.frame = 1;
        }
    }

    pub(crate) fn evict_gen(&self) -> u64 {
        self.evict_gen
    }

    pub(crate) fn mask_size(&self) -> [f32; 2] {
        [self.mask.size as f32, self.mask.size as f32]
    }

    pub(crate) fn color_size(&self) -> [f32; 2] {
        [self.color.size as f32, self.color.size as f32]
    }

    pub(crate) fn mask_bind_group(&self) -> &wgpu::BindGroup {
        &self.mask.bind_group
    }

    pub(crate) fn color_bind_group(&self) -> &wgpu::BindGroup {
        &self.color.bind_group
    }

    pub(crate) fn lookup(&mut self, key: &CacheKey) -> Option<GlyphBitmap> {
        if let Some(e) = self.mask.entries.get_mut(key) {
            e.last_used = self.frame;
            return Some((*e).into());
        }
        if let Some(e) = self.color.entries.get_mut(key) {
            e.last_used = self.frame;
            return Some((*e).into());
        }
        None
    }

    pub(crate) fn clear(&mut self, queue: &wgpu::Queue) {
        self.mask.clear(queue);
        self.color.clear(queue);
        self.evict_gen = self.evict_gen.wrapping_add(1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        key: CacheKey,
        kind: AtlasKind,
        width: u32,
        height: u32,
        left: i32,
        top: i32,
        data: &[u8],
    ) -> Option<GlyphBitmap> {
        let frame = self.frame;
        let page = match kind {
            AtlasKind::Mask => &mut self.mask,
            AtlasKind::Color => &mut self.color,
        };
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(page.bpp as usize)?;
        if width == 0 || height == 0 || data.len() < expected {
            return None;
        }
        let max_glyph = page.max_size.saturating_sub(PADDING * 2);
        if width > max_glyph || height > max_glyph {
            return None;
        }

        let pos = if let Some(p) = page.try_alloc(width, height) {
            p
        } else {
            let mut allocated = None;
            while page.grow(device, queue, tex_bgl, sampler) {
                if let Some(p) = page.try_alloc(width, height) {
                    allocated = Some(p);
                    break;
                }
            }
            if let Some(p) = allocated {
                p
            } else {
                page.compact_lru(queue, frame, width, height);
                self.evict_gen = self.evict_gen.wrapping_add(1);
                if let Some(p) = page.try_alloc(width, height) {
                    p
                } else {
                    page.clear(queue);
                    self.evict_gen = self.evict_gen.wrapping_add(1);
                    page.try_alloc(width, height)?
                }
            }
        };

        let slice = &data[..expected];
        page.write_shadow(pos.0, pos.1, width, height, slice);
        page.upload_rect(queue, pos.0, pos.1, width, height, slice);
        let entry = GlyphEntry {
            kind,
            atlas_x: pos.0,
            atlas_y: pos.1,
            width,
            height,
            left,
            top,
            last_used: frame,
        };
        page.entries.insert(key, entry);
        Some(entry.into())
    }
}
