//! cosmic-text şekillendirme (hücre başına, ligature kapalı), swash raster ve atlas yerleşimi.

use std::collections::HashMap;

use cosmic_text::{
    Attrs, Buffer, CacheKey, Family, FeatureTag, FontFeatures, FontSystem, Metrics, Shaping, Style,
    SwashCache, SwashContent, Weight, Wrap,
};
use nvgui_core::geometry::Size;

use crate::atlas::{AtlasKind, GlyphAtlas, GlyphBitmap};
use crate::device::Options;
use crate::quad::GlyphInstance;

#[derive(Debug, Clone, Copy)]
pub(crate) struct CellMetrics {
    pub(crate) cell: Size,
    pub(crate) baseline: f32,
}

#[derive(Debug, Clone, Copy)]
struct ShapedGlyph {
    cache_key: CacheKey,
    x: i32,
    y: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ShapeKey {
    text: String,
    bold: bool,
    italic: bool,
}

pub(crate) struct TextEngine {
    font_system: FontSystem,
    swash: SwashCache,
    scratch: Buffer,
    options: Options,
    features: FontFeatures,
    metrics: CellMetrics,
    font_version: u64,
    shape_cache: HashMap<ShapeKey, Vec<ShapedGlyph>>,
}

impl TextEngine {
    pub(crate) fn new(opts: Options) -> Self {
        let mut font_system = FontSystem::new();
        let swash = SwashCache::new();
        let sanitized = sanitize_options(opts);
        let features = no_ligature_features();
        let metrics = measure_cell(&mut font_system, &sanitized, &features);
        let mut scratch = Buffer::new(
            &mut font_system,
            Metrics::new(sanitized.font_px, metrics.cell.height as f32),
        );
        scratch.set_wrap(Wrap::None);
        scratch.set_size(None, None);

        Self {
            font_system,
            swash,
            scratch,
            options: sanitized,
            features,
            metrics,
            font_version: 1,
            shape_cache: HashMap::new(),
        }
    }

    pub(crate) fn set_font(&mut self, opts: Options) -> bool {
        let sanitized = sanitize_options(opts);
        if sanitized == self.options {
            return false;
        }
        self.options = sanitized;
        self.metrics = measure_cell(&mut self.font_system, &self.options, &self.features);
        self.scratch.set_metrics(Metrics::new(
            self.options.font_px,
            self.metrics.cell.height as f32,
        ));
        self.scratch.set_wrap(Wrap::None);
        self.scratch.set_size(None, None);
        self.shape_cache.clear();
        self.font_version = self.font_version.wrapping_add(1);
        true
    }

    pub(crate) fn cell_size(&self) -> Size {
        self.metrics.cell
    }

    pub(crate) fn baseline(&self) -> f32 {
        self.metrics.baseline
    }

    pub(crate) fn font_px(&self) -> f32 {
        self.options.font_px
    }

    pub(crate) fn font_version(&self) -> u64 {
        self.font_version
    }

    /// Tek hücre metin kümesini şekillendirip rasterize eder ve hücre kutusuna kırpılmış glif
    /// instance'larını üretir.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_cluster(
        &mut self,
        text: &str,
        bold: bool,
        italic: bool,
        cell_x: f32,
        cell_y: f32,
        cell_span: u32,
        color: [f32; 4],
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex_bgl: &wgpu::BindGroupLayout,
        glyph_sampler: &wgpu::Sampler,
        atlas: &mut GlyphAtlas,
        mask_out: &mut Vec<GlyphInstance>,
        color_out: &mut Vec<GlyphInstance>,
    ) {
        if text.is_empty() || text == " " {
            return;
        }

        let shaped = self.shape_cluster(text, bold, italic);
        let slot_w = (self.metrics.cell.width * cell_span.max(1)) as f32;
        let slot_h = self.metrics.cell.height as f32;
        let baseline = self.metrics.baseline;

        for sg in shaped {
            let Some(bmp) =
                self.rasterize_cached(sg.cache_key, device, queue, tex_bgl, glyph_sampler, atlas)
            else {
                continue;
            };

            let mut gx = sg.x as f32 + bmp.left as f32;
            let mut gy = baseline + sg.y as f32 - bmp.top as f32;
            let mut gw = bmp.width as f32;
            let mut gh = bmp.height as f32;

            // Geniş karakter veya renkli emoji hücreden büyükse en-boy oranını koruyarak sığdır.
            if (bmp.kind == AtlasKind::Color || cell_span > 1) && (gw > slot_w || gh > slot_h) {
                let scale = (slot_w / gw).min(slot_h / gh);
                gw *= scale;
                gh *= scale;
                gx = ((slot_w - gw) * 0.5).floor();
                gy = ((slot_h - gh) * 0.5).floor();
            } else if bmp.kind == AtlasKind::Color && cell_span > 1 {
                // Geniş emoji küçükse iki hücrelik alanda ortala.
                if gw < slot_w {
                    gx = ((slot_w - gw) * 0.5).floor();
                }
            }

            if let Some(inst) =
                clip_glyph_to_cell(cell_x, cell_y, gx, gy, gw, gh, slot_w, slot_h, &bmp, color)
            {
                match bmp.kind {
                    AtlasKind::Mask => mask_out.push(inst),
                    AtlasKind::Color => color_out.push(inst),
                }
            }
        }
    }

    fn shape_cluster(&mut self, text: &str, bold: bool, italic: bool) -> Vec<ShapedGlyph> {
        let key = ShapeKey {
            text: text.to_owned(),
            bold,
            italic,
        };
        if let Some(cached) = self.shape_cache.get(&key) {
            return cached.clone();
        }

        let family = family_from_name(&self.options.font_family);
        let attrs = Attrs::new()
            .family(family)
            .weight(if bold { Weight::BOLD } else { Weight::NORMAL })
            .style(if italic { Style::Italic } else { Style::Normal })
            .font_features(self.features.clone());

        self.scratch.set_text(text, &attrs, Shaping::Advanced, None);
        self.scratch
            .shape_until_scroll(&mut self.font_system, false);

        let mut glyphs = Vec::new();
        for run in self.scratch.layout_runs() {
            for g in run.glyphs {
                let phys = g.physical((0.0, 0.0), 1.0);
                glyphs.push(ShapedGlyph {
                    cache_key: phys.cache_key,
                    x: phys.x,
                    y: phys.y,
                });
            }
        }

        if self.shape_cache.len() > 8192 {
            self.shape_cache.clear();
        }
        self.shape_cache.insert(key, glyphs.clone());
        glyphs
    }

    fn rasterize_cached(
        &mut self,
        cache_key: CacheKey,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex_bgl: &wgpu::BindGroupLayout,
        glyph_sampler: &wgpu::Sampler,
        atlas: &mut GlyphAtlas,
    ) -> Option<GlyphBitmap> {
        if let Some(hit) = atlas.lookup(&cache_key) {
            return Some(hit);
        }

        let image = self
            .swash
            .get_image_uncached(&mut self.font_system, cache_key)?;
        let w = image.placement.width;
        let h = image.placement.height;
        if w == 0 || h == 0 {
            return None;
        }

        let (kind, pixels): (AtlasKind, Vec<u8>) = match image.content {
            SwashContent::Mask => (AtlasKind::Mask, image.data),
            SwashContent::SubpixelMask => {
                // RGBA alt piksel maskesini ortalama alfa değerine indirger.
                let mut mask = Vec::with_capacity((w * h) as usize);
                for px in image.data.chunks_exact(4) {
                    let avg = ((u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])) / 3) as u8;
                    mask.push(avg);
                }
                (AtlasKind::Mask, mask)
            }
            SwashContent::Color => (AtlasKind::Color, image.data),
        };

        atlas.insert(
            device,
            queue,
            tex_bgl,
            glyph_sampler,
            cache_key,
            kind,
            w,
            h,
            image.placement.left,
            image.placement.top,
            &pixels,
        )
    }
}

fn sanitize_options(mut opts: Options) -> Options {
    if !opts.font_px.is_finite() || opts.font_px < 4.0 {
        opts.font_px = 16.0;
    }
    if opts.font_family.trim().is_empty() {
        opts.font_family = "monospace".to_owned();
    }
    opts
}

fn family_from_name(name: &str) -> Family<'_> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("monospace") {
        Family::Monospace
    } else {
        Family::Name(trimmed)
    }
}

fn no_ligature_features() -> FontFeatures {
    let mut features = FontFeatures::new();
    features.disable(FeatureTag::STANDARD_LIGATURES);
    features.disable(FeatureTag::CONTEXTUAL_LIGATURES);
    features.disable(FeatureTag::CONTEXTUAL_ALTERNATES);
    features.disable(FeatureTag::DISCRETIONARY_LIGATURES);
    features
}

fn measure_cell(
    font_system: &mut FontSystem,
    opts: &Options,
    features: &FontFeatures,
) -> CellMetrics {
    let font_px = opts.font_px;
    let family = family_from_name(&opts.font_family);
    let attrs = Attrs::new().family(family).font_features(features.clone());

    let mut buf = Buffer::new(font_system, Metrics::new(font_px, font_px * 1.2));
    buf.set_wrap(Wrap::None);
    buf.set_size(None, None);

    let mut measure_char =
        |ch: &str| -> Option<(f32, cosmic_text::fontdb::ID, cosmic_text::Weight)> {
            buf.set_text(ch, &attrs, Shaping::Advanced, None);
            buf.shape_until_scroll(font_system, false);
            let run = buf.layout_runs().next()?;
            let g = run.glyphs.first()?;
            Some((g.w, g.font_id, g.font_weight))
        };

    let m_info = measure_char("M");
    let z_info = measure_char("0");

    let adv_m = m_info.map_or(0.0, |(w, _, _)| w);
    let adv_0 = z_info.map_or(0.0, |(w, _, _)| w);
    let raw_w = adv_m.max(adv_0);
    let cell_w = if raw_w > 0.5 {
        raw_w.round().max(1.0) as u32
    } else {
        (font_px * 0.6).round().max(1.0) as u32
    };

    let font_ref = m_info
        .or(z_info)
        .and_then(|(_, id, weight)| font_system.get_font(id, weight));
    let (cell_h, baseline) = if let Some(font) = font_ref {
        let fm = font.metrics();
        if fm.units_per_em > 0 {
            let scale = font_px / f32::from(fm.units_per_em);
            let ascent = (fm.ascent * scale).max(0.0);
            let descent = (-fm.descent).max(0.0) * scale;
            let leading = fm.leading.max(0.0) * scale;
            let raw_h = ascent + descent + leading;
            let cell_h = raw_h.round().max(font_px.round()).max(1.0) as u32;
            let extra = (cell_h as f32 - (ascent + descent)).max(0.0);
            let baseline = (extra * 0.5 + ascent)
                .round()
                .clamp(1.0, (cell_h as f32 - 1.0).max(1.0));
            (cell_h, baseline)
        } else {
            fallback_vertical(font_px)
        }
    } else {
        fallback_vertical(font_px)
    };

    CellMetrics {
        cell: Size {
            width: cell_w,
            height: cell_h,
        },
        baseline,
    }
}

fn fallback_vertical(font_px: f32) -> (u32, f32) {
    let cell_h = (font_px * 1.2).round().max(1.0) as u32;
    let baseline = (font_px * 0.95)
        .round()
        .clamp(1.0, (cell_h as f32 - 1.0).max(1.0));
    (cell_h, baseline)
}

#[allow(clippy::too_many_arguments)]
fn clip_glyph_to_cell(
    cell_x: f32,
    cell_y: f32,
    gx: f32,
    gy: f32,
    gw: f32,
    gh: f32,
    slot_w: f32,
    slot_h: f32,
    bmp: &GlyphBitmap,
    color: [f32; 4],
) -> Option<GlyphInstance> {
    if gw <= 0.0 || gh <= 0.0 {
        return None;
    }
    let qx0 = gx;
    let qy0 = gy;
    let qx1 = gx + gw;
    let qy1 = gy + gh;

    let cx0 = qx0.max(0.0);
    let cy0 = qy0.max(0.0);
    let cx1 = qx1.min(slot_w);
    let cy1 = qy1.min(slot_h);
    if cx1 <= cx0 || cy1 <= cy0 {
        return None;
    }

    let u0 = bmp.atlas_x as f32;
    let v0 = bmp.atlas_y as f32;
    let uw = bmp.width as f32;
    let vh = bmp.height as f32;

    let tx0 = (cx0 - qx0) / gw;
    let tx1 = (cx1 - qx0) / gw;
    let ty0 = (cy0 - qy0) / gh;
    let ty1 = (cy1 - qy0) / gh;

    Some(GlyphInstance {
        pos: [cell_x + cx0, cell_y + cy0],
        size: [cx1 - cx0, cy1 - cy0],
        uv_px_min: [u0 + uw * tx0, v0 + vh * ty0],
        uv_px_max: [u0 + uw * tx1, v0 + vh * ty1],
        color,
    })
}
