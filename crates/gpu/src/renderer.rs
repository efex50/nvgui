//! `Renderer` trait'inin `WgpuRenderer` uygulaması ve tek-pass instanced sahne çizimi.

use std::collections::HashMap;
use std::ops::Range;

use nvgui_core::frame::{CpuFrame, DmabufFrame, DmabufSupport};
use nvgui_core::geometry::{Point, Rect, Size};
use nvgui_core::grid::Grids;
use nvgui_core::id::{GridId, ImageKey, SurfaceRef};
use nvgui_core::scene::{Draw, Scene};

use crate::atlas::GlyphAtlas;
use crate::cells::{GridCache, emit_cursor};
use crate::device::{GpuContext, Options, WindowSurface};
use crate::preload;
use crate::quad::{
    GLYPH_STRIDE, GlyphInstance, GpuPipelines, GrowableBuffer, IMAGE_STRIDE, ImageInstance,
    RECT_STRIDE, RectInstance,
};
use crate::text::TextEngine;
use crate::upload::TextureCache;
use crate::{GpuError, Renderer};

type Scissor = (u32, u32, u32, u32);

enum DrawCmd {
    Rects {
        scissor: Scissor,
        instances: Range<u32>,
    },
    Image {
        scissor: Scissor,
        key: ImageKey,
        instances: Range<u32>,
    },
    GlyphMask {
        scissor: Scissor,
        instances: Range<u32>,
    },
    GlyphColor {
        scissor: Scissor,
        instances: Range<u32>,
    },
}

pub struct WgpuRenderer {
    ctx: GpuContext,
    pipelines: GpuPipelines,
    textures: TextureCache,
    atlas: GlyphAtlas,
    text: TextEngine,
    grid_cache: GridCache,
    rect_buf: GrowableBuffer,
    image_buf: GrowableBuffer,
    mask_buf: GrowableBuffer,
    color_buf: GrowableBuffer,
    // Kare başına tekrar kullanılan çizim tamponları (allocation azaltmak için).
    rect_bytes: Vec<u8>,
    image_bytes: Vec<u8>,
    mask_bytes: Vec<u8>,
    color_bytes: Vec<u8>,
    rect_count: u32,
    image_count: u32,
    mask_count: u32,
    color_count: u32,
    cmds: Vec<DrawCmd>,
}

impl WgpuRenderer {
    pub fn for_window(
        target: impl Into<wgpu::SurfaceTarget<'static>> + Clone + Send,
        size: Size,
        opts: Options,
        on_cell_size: impl FnOnce(Size),
    ) -> Result<(Self, WindowSurface), GpuError> {
        Self::build(
            || {
                if let Some(ready) = preload::take()
                    && let Some((ctx, surface)) =
                        ready
                            .ctx
                            .attach_window(&ready.instance, target.clone(), size)
                {
                    return Ok((ctx, Some(ready.pipelines), surface));
                }
                GpuContext::for_window(target, size).map(|(ctx, surface)| (ctx, None, surface))
            },
            opts,
            on_cell_size,
        )
    }

    pub fn headless(opts: Options, format: wgpu::TextureFormat) -> Result<Self, GpuError> {
        Self::headless_with(opts, format, |_| {})
    }

    pub fn headless_with(
        opts: Options,
        format: wgpu::TextureFormat,
        on_cell_size: impl FnOnce(Size),
    ) -> Result<Self, GpuError> {
        Self::build(
            || GpuContext::headless(format).map(|ctx| (ctx, None, ())),
            opts,
            on_cell_size,
        )
        .map(|(renderer, ())| renderer)
    }

    /// GPU'yu ayrı thread'de açar; bu sırada font ölçülür ve `on_cell_size` çağrılır.
    fn build<T: Send>(
        open_gpu: impl FnOnce() -> Result<(GpuContext, Option<GpuPipelines>, T), GpuError> + Send,
        opts: Options,
        on_cell_size: impl FnOnce(Size),
    ) -> Result<(Self, T), GpuError> {
        std::thread::scope(|scope| {
            let gpu = std::thread::Builder::new()
                .name("nvgui-gpu-init".to_owned())
                .spawn_scoped(scope, || {
                    let (ctx, ready, extra) = open_gpu()?;
                    let pipelines = ready
                        .filter(|_| ctx.format == preload::FORMAT)
                        .unwrap_or_else(|| GpuPipelines::new(&ctx.device, ctx.format));
                    Ok((ctx, pipelines, extra))
                })
                .map_err(|e| GpuError::NoAdapter(e.to_string()))?;
            let text = TextEngine::new(opts);
            on_cell_size(text.cell_size());
            let (ctx, pipelines, extra) = gpu.join().unwrap_or_else(|_| {
                Err(GpuError::NoAdapter(
                    "GPU başlatma thread'i panikledi".to_owned(),
                ))
            })?;
            Ok((Self::from_parts(ctx, pipelines, text), extra))
        })
    }

    fn from_parts(ctx: GpuContext, pipelines: GpuPipelines, text: TextEngine) -> Self {
        let atlas = GlyphAtlas::new(
            &ctx.device,
            &pipelines.tex_bgl,
            &pipelines.glyph_sampler,
            ctx.max_texture_dimension_2d,
        );
        let rect_buf = GrowableBuffer::new(&ctx.device, "nvgui rect instances", 1024 * RECT_STRIDE);
        let image_buf =
            GrowableBuffer::new(&ctx.device, "nvgui image instances", 64 * IMAGE_STRIDE);
        let mask_buf = GrowableBuffer::new(
            &ctx.device,
            "nvgui glyph mask instances",
            2048 * GLYPH_STRIDE,
        );
        let color_buf = GrowableBuffer::new(
            &ctx.device,
            "nvgui glyph color instances",
            128 * GLYPH_STRIDE,
        );

        Self {
            ctx,
            pipelines,
            textures: TextureCache::default(),
            atlas,
            text,
            grid_cache: GridCache::default(),
            rect_buf,
            image_buf,
            mask_buf,
            color_buf,
            rect_bytes: Vec::new(),
            image_bytes: Vec::new(),
            mask_bytes: Vec::new(),
            color_bytes: Vec::new(),
            rect_count: 0,
            image_count: 0,
            mask_count: 0,
            color_count: 0,
            cmds: Vec::new(),
        }
    }

    /// `None`: bu GPU DMA-BUF alamıyor, uygulamalar `wl_shm` kullanır.
    pub fn dmabuf_support(&self) -> Option<DmabufSupport> {
        self.ctx.dmabuf.clone()
    }

    pub fn has_font_family(&mut self, name: &str) -> bool {
        self.text.has_family(name)
    }

    pub fn set_font(&mut self, opts: Options) {
        if self.text.set_font(opts) {
            self.atlas.clear(&self.ctx.queue);
            self.grid_cache.clear();
        }
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.ctx.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.ctx.queue
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.ctx.format
    }

    pub fn is_device_lost(&self) -> bool {
        self.ctx.is_lost()
    }

    pub fn max_texture_dimension_2d(&self) -> u32 {
        self.ctx.max_texture_dimension_2d
    }

    fn reset_frame_batches(&mut self) {
        self.rect_bytes.clear();
        self.image_bytes.clear();
        self.mask_bytes.clear();
        self.color_bytes.clear();
        self.rect_count = 0;
        self.image_count = 0;
        self.mask_count = 0;
        self.color_count = 0;
        self.cmds.clear();
    }

    fn push_rect(&mut self, scissor: Scissor, inst: RectInstance) {
        let start = self.rect_count;
        inst.write_bytes(&mut self.rect_bytes);
        self.rect_count += 1;
        if let Some(DrawCmd::Rects {
            scissor: prev_s,
            instances,
        }) = self.cmds.last_mut()
            && *prev_s == scissor
        {
            instances.end = self.rect_count;
            return;
        }
        self.cmds.push(DrawCmd::Rects {
            scissor,
            instances: start..self.rect_count,
        });
    }

    fn push_image(&mut self, scissor: Scissor, key: ImageKey, inst: ImageInstance) {
        let start = self.image_count;
        inst.write_bytes(&mut self.image_bytes);
        self.image_count += 1;
        if let Some(DrawCmd::Image {
            scissor: prev_s,
            key: prev_k,
            instances,
        }) = self.cmds.last_mut()
            && *prev_s == scissor
            && *prev_k == key
        {
            instances.end = self.image_count;
            return;
        }
        self.cmds.push(DrawCmd::Image {
            scissor,
            key,
            instances: start..self.image_count,
        });
    }

    fn push_glyph_mask(&mut self, scissor: Scissor, inst: GlyphInstance) {
        let start = self.mask_count;
        inst.write_bytes(&mut self.mask_bytes);
        self.mask_count += 1;
        if let Some(DrawCmd::GlyphMask {
            scissor: prev_s,
            instances,
        }) = self.cmds.last_mut()
            && *prev_s == scissor
        {
            instances.end = self.mask_count;
            return;
        }
        self.cmds.push(DrawCmd::GlyphMask {
            scissor,
            instances: start..self.mask_count,
        });
    }

    fn push_glyph_color(&mut self, scissor: Scissor, inst: GlyphInstance) {
        let start = self.color_count;
        inst.write_bytes(&mut self.color_bytes);
        self.color_count += 1;
        if let Some(DrawCmd::GlyphColor {
            scissor: prev_s,
            instances,
        }) = self.cmds.last_mut()
            && *prev_s == scissor
        {
            instances.end = self.color_count;
            return;
        }
        self.cmds.push(DrawCmd::GlyphColor {
            scissor,
            instances: start..self.color_count,
        });
    }
}

impl Renderer for WgpuRenderer {
    fn upload(&mut self, frame: &CpuFrame) -> Result<(), GpuError> {
        if self.ctx.is_lost() {
            return Err(GpuError::DeviceLost);
        }
        self.textures.upload(
            &self.ctx.device,
            &self.ctx.queue,
            &self.pipelines.tex_bgl,
            &self.pipelines.image_sampler,
            self.ctx.max_texture_dimension_2d,
            frame,
        )?;
        if self.ctx.is_lost() {
            return Err(GpuError::DeviceLost);
        }
        Ok(())
    }

    fn upload_dmabuf(&mut self, frame: &DmabufFrame) -> Result<(), GpuError> {
        if self.ctx.is_lost() {
            return Err(GpuError::DeviceLost);
        }
        self.textures.upload_dmabuf(
            &self.ctx.device,
            &self.ctx.queue,
            &self.pipelines.tex_bgl,
            &self.pipelines.image_sampler,
            self.ctx.max_texture_dimension_2d,
            frame,
        )?;
        if self.ctx.is_lost() {
            return Err(GpuError::DeviceLost);
        }
        Ok(())
    }

    fn render(
        &mut self,
        scene: &Scene,
        grids: &Grids,
        target: &wgpu::TextureView,
    ) -> Result<(), GpuError> {
        if self.ctx.is_lost() {
            return Err(GpuError::DeviceLost);
        }

        let tex_size = target.texture().size();
        let target_w = tex_size.width;
        let target_h = tex_size.height;
        if target_w == 0 || target_h == 0 {
            return Ok(());
        }

        self.atlas.begin_frame();
        self.reset_frame_batches();

        let mut order: Vec<usize> = (0..scene.nodes.len()).collect();
        order.sort_by_key(|&i| (scene.nodes[i].z, scene.nodes[i].order));

        // Draw::Cursor için grid başlangıç noktalarını sahneden topla.
        let mut grid_origins: HashMap<GridId, Point> = HashMap::new();
        for &i in &order {
            if let Draw::Grid { grid, origin } = scene.nodes[i].draw {
                grid_origins.insert(grid, origin);
            }
        }

        let cell_size = self.text.cell_size();
        let mut cursor_rects = Vec::new();
        let mut cursor_masks = Vec::new();
        let mut cursor_colors = Vec::new();

        for idx in order {
            let node = &scene.nodes[idx];
            let Some(scissor) = clamp_scissor(node.clip, target_w, target_h) else {
                continue;
            };

            match node.draw {
                Draw::Fill { rgba } => {
                    self.push_rect(
                        scissor,
                        RectInstance::solid(
                            node.clip.x,
                            node.clip.y,
                            node.clip.width,
                            node.clip.height,
                            rgba,
                        ),
                    );
                }
                Draw::Border { rgba, width } => {
                    if !width.is_finite() || width <= 0.0 {
                        continue;
                    }
                    let Rect {
                        x,
                        y,
                        width: rw,
                        height: rh,
                    } = node.clip;
                    let bw = width;
                    if bw * 2.0 >= rw || bw * 2.0 >= rh {
                        self.push_rect(scissor, RectInstance::solid(x, y, rw, rh, rgba));
                    } else {
                        // Örtüşmeyen 4 kenar şeridi (yarı saydam kenarlıkta köşe çift karışmasın).
                        self.push_rect(scissor, RectInstance::solid(x, y, rw, bw, rgba));
                        self.push_rect(scissor, RectInstance::solid(x, y + rh - bw, rw, bw, rgba));
                        self.push_rect(
                            scissor,
                            RectInstance::solid(x, y + bw, bw, rh - bw * 2.0, rgba),
                        );
                        self.push_rect(
                            scissor,
                            RectInstance::solid(x + rw - bw, y + bw, bw, rh - bw * 2.0, rgba),
                        );
                    }
                }
                Draw::Image { image, transform } | Draw::Embed { image, transform } => {
                    let Some(tex) = self.textures.get(&image) else {
                        continue;
                    };
                    if !transform.scale.is_finite() || transform.scale <= 0.0 {
                        continue;
                    }
                    let px = (0.0 - transform.scroll.x) * transform.scale + transform.origin.x;
                    let py = (0.0 - transform.scroll.y) * transform.scale + transform.origin.y;
                    let pw = tex.layout.width as f32 * transform.scale;
                    let ph = tex.layout.height as f32 * transform.scale;
                    let mode = tex.alpha_mode_value();
                    self.push_image(
                        scissor,
                        image,
                        ImageInstance {
                            pos: [px, py],
                            size: [pw, ph],
                            uv_min: [0.0, 0.0],
                            uv_max: [1.0, 1.0],
                            mode,
                        },
                    );
                }
                Draw::Grid { grid, origin } => {
                    let Some(grid_data) = grids.grids.get(&grid) else {
                        continue;
                    };
                    let cached = self.grid_cache.get_or_build(
                        grid,
                        grid_data,
                        grids,
                        &mut self.text,
                        &self.ctx.device,
                        &self.ctx.queue,
                        &self.pipelines.tex_bgl,
                        &self.pipelines.glyph_sampler,
                        &mut self.atlas,
                    );
                    let dx = origin.x;
                    let dy = origin.y;

                    let bg_start = self.rect_count;
                    for r in &cached.bg_rects {
                        r.with_offset(dx, dy).write_bytes(&mut self.rect_bytes);
                        self.rect_count += 1;
                    }
                    for r in &cached.box_rects {
                        r.with_offset(dx, dy).write_bytes(&mut self.rect_bytes);
                        self.rect_count += 1;
                    }
                    if self.rect_count > bg_start {
                        push_rect_range(&mut self.cmds, scissor, bg_start..self.rect_count);
                    }

                    let mask_start = self.mask_count;
                    for g in &cached.mask_glyphs {
                        g.with_offset(dx, dy).write_bytes(&mut self.mask_bytes);
                        self.mask_count += 1;
                    }
                    if self.mask_count > mask_start {
                        push_mask_range(&mut self.cmds, scissor, mask_start..self.mask_count);
                    }

                    let color_start = self.color_count;
                    for g in &cached.color_glyphs {
                        g.with_offset(dx, dy).write_bytes(&mut self.color_bytes);
                        self.color_count += 1;
                    }
                    if self.color_count > color_start {
                        push_color_range(&mut self.cmds, scissor, color_start..self.color_count);
                    }

                    let deco_start = self.rect_count;
                    for r in &cached.deco_rects {
                        r.with_offset(dx, dy).write_bytes(&mut self.rect_bytes);
                        self.rect_count += 1;
                    }
                    if self.rect_count > deco_start {
                        push_rect_range(&mut self.cmds, scissor, deco_start..self.rect_count);
                    }
                }
                Draw::Cursor { grid } => {
                    let origin = grid_origins.get(&grid).copied().or_else(|| {
                        grids.placements.get(&grid).map(|p| Point {
                            x: p.col as f32 * cell_size.width as f32,
                            y: p.row as f32 * cell_size.height as f32,
                        })
                    });
                    let Some(origin) = origin else {
                        continue;
                    };
                    cursor_rects.clear();
                    cursor_masks.clear();
                    cursor_colors.clear();
                    emit_cursor(
                        grid,
                        origin,
                        grids,
                        &mut self.text,
                        &self.ctx.device,
                        &self.ctx.queue,
                        &self.pipelines.tex_bgl,
                        &self.pipelines.glyph_sampler,
                        &mut self.atlas,
                        &mut cursor_rects,
                        &mut cursor_masks,
                        &mut cursor_colors,
                    );
                    for r in cursor_rects.drain(..) {
                        self.push_rect(scissor, r);
                    }
                    for g in cursor_masks.drain(..) {
                        self.push_glyph_mask(scissor, g);
                    }
                    for g in cursor_colors.drain(..) {
                        self.push_glyph_color(scissor, g);
                    }
                }
            }
        }

        // Uniform ve instance tamponlarını yükle.
        self.pipelines.update_globals(
            &self.ctx.queue,
            [target_w as f32, target_h as f32],
            self.atlas.mask_size(),
            self.atlas.color_size(),
        );
        self.rect_buf
            .upload(&self.ctx.device, &self.ctx.queue, &self.rect_bytes);
        self.image_buf
            .upload(&self.ctx.device, &self.ctx.queue, &self.image_bytes);
        self.mask_buf
            .upload(&self.ctx.device, &self.ctx.queue, &self.mask_bytes);
        self.color_buf
            .upload(&self.ctx.device, &self.ctx.queue, &self.color_bytes);

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nvgui render encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nvgui main pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.pipelines.globals_bg, &[]);

            for cmd in &self.cmds {
                match cmd {
                    DrawCmd::Rects { scissor, instances } => {
                        pass.set_scissor_rect(scissor.0, scissor.1, scissor.2, scissor.3);
                        pass.set_pipeline(&self.pipelines.rect_pipeline);
                        pass.set_vertex_buffer(0, self.rect_buf.buffer.slice(..));
                        pass.draw(0..6, instances.clone());
                    }
                    DrawCmd::Image {
                        scissor,
                        key,
                        instances,
                    } => {
                        let Some(tex) = self.textures.get(key) else {
                            continue;
                        };
                        pass.set_scissor_rect(scissor.0, scissor.1, scissor.2, scissor.3);
                        pass.set_pipeline(&self.pipelines.image_pipeline);
                        pass.set_bind_group(1, &tex.bind_group, &[]);
                        pass.set_vertex_buffer(0, self.image_buf.buffer.slice(..));
                        pass.draw(0..6, instances.clone());
                    }
                    DrawCmd::GlyphMask { scissor, instances } => {
                        pass.set_scissor_rect(scissor.0, scissor.1, scissor.2, scissor.3);
                        pass.set_pipeline(&self.pipelines.glyph_mask_pipeline);
                        pass.set_bind_group(1, self.atlas.mask_bind_group(), &[]);
                        pass.set_vertex_buffer(0, self.mask_buf.buffer.slice(..));
                        pass.draw(0..6, instances.clone());
                    }
                    DrawCmd::GlyphColor { scissor, instances } => {
                        pass.set_scissor_rect(scissor.0, scissor.1, scissor.2, scissor.3);
                        pass.set_pipeline(&self.pipelines.glyph_color_pipeline);
                        pass.set_bind_group(1, self.atlas.color_bind_group(), &[]);
                        pass.set_vertex_buffer(0, self.color_buf.buffer.slice(..));
                        pass.draw(0..6, instances.clone());
                    }
                }
            }
        }

        self.ctx.queue.submit(Some(encoder.finish()));
        if self.ctx.is_lost() {
            return Err(GpuError::DeviceLost);
        }
        Ok(())
    }

    fn cell_size(&self) -> Size {
        self.text.cell_size()
    }

    fn release(&mut self, surface: SurfaceRef) {
        self.textures.release(surface);
    }

    fn rekey(&mut self, from: SurfaceRef, to: SurfaceRef) {
        self.textures.rekey(from, to);
    }
}

fn push_rect_range(cmds: &mut Vec<DrawCmd>, scissor: Scissor, range: Range<u32>) {
    if let Some(DrawCmd::Rects {
        scissor: prev_s,
        instances,
    }) = cmds.last_mut()
        && *prev_s == scissor
        && instances.end == range.start
    {
        instances.end = range.end;
        return;
    }
    cmds.push(DrawCmd::Rects {
        scissor,
        instances: range,
    });
}

fn push_mask_range(cmds: &mut Vec<DrawCmd>, scissor: Scissor, range: Range<u32>) {
    if let Some(DrawCmd::GlyphMask {
        scissor: prev_s,
        instances,
    }) = cmds.last_mut()
        && *prev_s == scissor
        && instances.end == range.start
    {
        instances.end = range.end;
        return;
    }
    cmds.push(DrawCmd::GlyphMask {
        scissor,
        instances: range,
    });
}

fn push_color_range(cmds: &mut Vec<DrawCmd>, scissor: Scissor, range: Range<u32>) {
    if let Some(DrawCmd::GlyphColor {
        scissor: prev_s,
        instances,
    }) = cmds.last_mut()
        && *prev_s == scissor
        && instances.end == range.start
    {
        instances.end = range.end;
        return;
    }
    cmds.push(DrawCmd::GlyphColor {
        scissor,
        instances: range,
    });
}

pub(crate) fn clamp_scissor(clip: Rect, target_w: u32, target_h: u32) -> Option<Scissor> {
    if !clip.x.is_finite()
        || !clip.y.is_finite()
        || !clip.width.is_finite()
        || !clip.height.is_finite()
    {
        return None;
    }
    if clip.width <= 0.0 || clip.height <= 0.0 {
        return None;
    }
    let tw = target_w as f32;
    let th = target_h as f32;
    let x0 = clip.x.floor().clamp(0.0, tw) as u32;
    let y0 = clip.y.floor().clamp(0.0, th) as u32;
    let x1 = (clip.x + clip.width).ceil().clamp(0.0, tw) as u32;
    let y1 = (clip.y + clip.height).ceil().clamp(0.0, th) as u32;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}
