//! `skrifa::color` + `tiny-skia` ile COLRv0 / COLRv1 renkli glif rasterleştirici.
//!
//! `swash 0.2.11` yalnızca COLRv0 ve renkli bitmap (`CBDT`/`sbix`) tablolarını desteklediği için
//! Fedora 45'teki `Noto-COLRv1.ttf` gibi COLRv1 emoji fontlarında `None` döner. Bu modül,
//! `skrifa::color::ColorPainter` çağrılarını `tiny-skia` piksel tamponuna (düz RGBA) işler.

use std::f32::consts::TAU;

use cosmic_text::{CacheKey, FontSystem};
use skrifa::color::{
    Brush, ColorGlyph, ColorGlyphFormat, ColorPainter, ColorStop, CompositeMode, Extend,
    Transform as ColrTransform,
};
use skrifa::instance::{LocationRef, NormalizedCoord, Size as FontSize};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use tiny_skia::{
    BlendMode, Color, FillRule, GradientStop, LinearGradient, Mask, Paint, Path, PathBuilder,
    Pixmap, Point as SkPoint, RadialGradient, Rect as SkRect, SpreadMode, Transform as SkTransform,
};

use crate::atlas::AtlasKind;

pub(crate) struct ColorRaster {
    pub(crate) kind: AtlasKind,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) pixels: Vec<u8>,
}

const MAX_RASTER_DIM: u32 = 512;
const MAX_LAYER_DEPTH: usize = 32;

/// Font `COLR` v1 tablosu içeriyor mu? (Sonuç `TextEngine` içinde font kimliğine göre önbelleklenir.)
pub(crate) fn font_has_colrv1(font_system: &FontSystem, font_id: cosmic_text::fontdb::ID) -> bool {
    font_system
        .db()
        .with_face_data(font_id, |data, face_index| {
            FontRef::from_index(data, face_index)
                .ok()
                .and_then(|f| f.colr().ok())
                .is_some_and(|c| c.version() >= 1)
        })
        .unwrap_or(false)
}

/// Font `COLR` v1 glifi içeriyorsa `skrifa` + `tiny-skia` ile düz RGBA olarak rasterize eder.
pub(crate) fn rasterize_colrv1_glyph(
    font_system: &mut FontSystem,
    cache_key: CacheKey,
) -> Option<ColorRaster> {
    let font_px = f32::from_bits(cache_key.font_size_bits);
    if !font_px.is_finite() || font_px <= 0.0 {
        return None;
    }
    let gid = GlyphId::new(u32::from(cache_key.glyph_id));

    font_system
        .db()
        .with_face_data(cache_key.font_id, |data, face_index| {
            let font = FontRef::from_index(data, face_index).ok()?;
            let colr = font.colr().ok()?;
            if colr.version() < 1 {
                return None;
            }
            let cpal = font.cpal().ok()?;
            let palette = cpal.color_records_array()?.ok()?;
            let glyph = font.color_glyphs().get(gid)?;
            if !matches!(glyph.format(), ColorGlyphFormat::ColrV1) {
                return None;
            }
            render_color_glyph(&font, &glyph, palette, font_px)
        })
        .flatten()
}

fn render_color_glyph(
    font: &FontRef<'_>,
    glyph: &ColorGlyph<'_>,
    palette: &[skrifa::color::Color],
    font_px: f32,
) -> Option<ColorRaster> {
    let upem = f32::from(font.head().ok()?.units_per_em());
    if upem <= 0.0 {
        return None;
    }
    let scale = font_px / upem;
    let location = LocationRef::default();

    let (min_x, min_y, max_x, max_y) =
        if let Some(bb) = glyph.bounding_box(location, FontSize::new(font_px)) {
            (bb.x_min, bb.y_min, bb.x_max, bb.y_max)
        } else {
            let m = font.metrics(FontSize::new(font_px), location);
            (0.0, m.descent, font_px, m.ascent)
        };

    let x0 = min_x.floor() as i32;
    let x1 = max_x.ceil() as i32;
    let y0 = min_y.floor() as i32;
    let y1 = max_y.ceil() as i32;
    let width = x1.saturating_sub(x0).max(0) as u32;
    let height = y1.saturating_sub(y0).max(0) as u32;
    if width == 0 || height == 0 || width > MAX_RASTER_DIM || height > MAX_RASTER_DIM {
        return None;
    }

    let root_pixmap = Pixmap::new(width, height)?;
    // Font uzayında +Y yukarıdır; piksel tamponunda +Y aşağıdır.
    let base_transform = SkTransform::from_row(scale, 0.0, 0.0, -scale, -(x0 as f32), y1 as f32);

    let mut painter = SkiaColorPainter {
        font,
        palette,
        coords: &[],
        base_transform,
        transforms: vec![base_transform],
        clips: Vec::new(),
        layers: vec![LayerEntry {
            pixmap: root_pixmap,
            mode: BlendMode::SourceOver,
            clip_mask: None,
        }],
        width,
        height,
    };

    if glyph.paint(location, &mut painter).is_err() {
        return None;
    }

    let mut pixmap = painter.layers.pop()?.pixmap;
    let raw = pixmap.data_mut();
    let mut has_alpha = false;
    // tiny-skia premultiplied RGBA üretir; shader düz (straight) RGBA bekler.
    for px in raw.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            continue;
        }
        has_alpha = true;
        if a < 255 {
            let av = u16::from(a);
            px[0] = ((u16::from(px[0]) * 255 + av / 2) / av).min(255) as u8;
            px[1] = ((u16::from(px[1]) * 255 + av / 2) / av).min(255) as u8;
            px[2] = ((u16::from(px[2]) * 255 + av / 2) / av).min(255) as u8;
        }
    }
    if !has_alpha {
        return None;
    }

    Some(ColorRaster {
        kind: AtlasKind::Color,
        width,
        height,
        left: x0,
        top: y1,
        pixels: pixmap.take(),
    })
}

struct LayerEntry {
    pixmap: Pixmap,
    mode: BlendMode,
    clip_mask: Option<Mask>,
}

struct SkiaColorPainter<'a> {
    font: &'a FontRef<'a>,
    palette: &'a [skrifa::color::Color],
    coords: &'a [NormalizedCoord],
    base_transform: SkTransform,
    transforms: Vec<SkTransform>,
    clips: Vec<Option<Mask>>,
    layers: Vec<LayerEntry>,
    width: u32,
    height: u32,
}

impl SkiaColorPainter<'_> {
    fn cur_transform(&self) -> SkTransform {
        self.transforms
            .last()
            .copied()
            .unwrap_or(self.base_transform)
    }

    fn cur_mask(&self) -> Option<&Mask> {
        self.clips.iter().rev().find_map(Option::as_ref)
    }

    fn resolve_color(&self, palette_index: u16, alpha: f32) -> Color {
        let a_mul = alpha.clamp(0.0, 1.0);
        if palette_index == 0xFFFF {
            // Ön plan rengi (varsayılan opak beyaz).
            return Color::from_rgba(1.0, 1.0, 1.0, a_mul).unwrap_or(Color::WHITE);
        }
        let Some(rec) = self.palette.get(usize::from(palette_index)) else {
            return Color::TRANSPARENT;
        };
        Color::from_rgba8(
            rec.red,
            rec.green,
            rec.blue,
            ((f32::from(rec.alpha) * a_mul).round().clamp(0.0, 255.0)) as u8,
        )
    }

    fn glyph_path(&self, glyph_id: GlyphId) -> Option<Path> {
        let outline = self.font.outline_glyphs().get(glyph_id)?;
        let mut pen = SkiaPen(PathBuilder::new());
        outline
            .draw(
                DrawSettings::unhinted(FontSize::unscaled(), self.coords),
                &mut pen,
            )
            .ok()?;
        pen.0.finish()
    }

    fn intersect_mask(&self, next: Mask) -> Option<Mask> {
        let Some(prev) = self.cur_mask() else {
            return Some(next);
        };
        let mut merged = next;
        for (dst, src) in merged.data_mut().iter_mut().zip(prev.data().iter()) {
            *dst = ((u16::from(*dst) * u16::from(*src) + 127) / 255) as u8;
        }
        Some(merged)
    }

    fn push_path_clip(&mut self, path: &Path, transform: SkTransform) {
        let Some(mut mask) = Mask::new(self.width, self.height) else {
            self.clips.push(self.cur_mask().cloned());
            return;
        };
        mask.fill_path(path, FillRule::Winding, true, transform);
        let combined = self.intersect_mask(mask);
        self.clips.push(combined);
    }

    fn build_stops(&self, stops: &[ColorStop]) -> Vec<(f32, Color)> {
        let mut out = Vec::with_capacity(stops.len());
        for s in stops {
            let color = self.resolve_color(s.palette_index, s.alpha);
            out.push((s.offset.clamp(0.0, 1.0), color));
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out
    }

    fn to_gradient_stops(stops: &[(f32, Color)]) -> Vec<GradientStop> {
        stops
            .iter()
            .map(|&(pos, color)| GradientStop::new(pos, color))
            .collect()
    }

    fn make_paint(&self, brush: &Brush<'_>, transform: SkTransform) -> Option<Paint<'static>> {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        match brush {
            Brush::Solid {
                palette_index,
                alpha,
            } => {
                paint.set_color(self.resolve_color(*palette_index, *alpha));
                Some(paint)
            }
            Brush::LinearGradient {
                p0,
                p1,
                color_stops,
                extend,
            } => {
                let stops = self.build_stops(color_stops);
                if stops.is_empty() {
                    return None;
                }
                if stops.len() == 1 {
                    paint.set_color(stops[0].1);
                    return Some(paint);
                }
                let shader = LinearGradient::new(
                    SkPoint::from_xy(p0.x, p0.y),
                    SkPoint::from_xy(p1.x, p1.y),
                    Self::to_gradient_stops(&stops),
                    map_extend(*extend),
                    transform,
                )?;
                paint.shader = shader;
                Some(paint)
            }
            Brush::RadialGradient {
                c0,
                r0,
                c1,
                r1,
                color_stops,
                extend,
            } => {
                let stops = self.build_stops(color_stops);
                if stops.is_empty() {
                    return None;
                }
                if stops.len() == 1 {
                    paint.set_color(stops[0].1);
                    return Some(paint);
                }
                let (mut sc0, mut sr0, mut sc1, mut sr1) = (*c0, *r0, *c1, *r1);
                if sr0 < 0.0 && sr1 < 0.0 {
                    return None;
                }
                if sr0 < 0.0 {
                    let dr = sr1 - sr0;
                    if dr.abs() < 1e-6 {
                        return None;
                    }
                    let t = -sr0 / dr;
                    sc0 = skrifa::raw::types::Point::new(
                        sc0.x + (sc1.x - sc0.x) * t,
                        sc0.y + (sc1.y - sc0.y) * t,
                    );
                    sr0 = 0.0;
                } else if sr1 < 0.0 {
                    let dr = sr0 - sr1;
                    if dr.abs() < 1e-6 {
                        return None;
                    }
                    let t = -sr1 / dr;
                    sc1 = skrifa::raw::types::Point::new(
                        sc1.x + (sc0.x - sc1.x) * t,
                        sc1.y + (sc0.y - sc1.y) * t,
                    );
                    sr1 = 0.0;
                }
                let shader = RadialGradient::new(
                    SkPoint::from_xy(sc0.x, sc0.y),
                    sr0.max(0.0),
                    SkPoint::from_xy(sc1.x, sc1.y),
                    sr1.max(0.0),
                    Self::to_gradient_stops(&stops),
                    map_extend(*extend),
                    transform,
                )?;
                paint.shader = shader;
                Some(paint)
            }
            Brush::SweepGradient {
                c0,
                start_angle,
                end_angle,
                color_stops,
                extend,
            } => {
                // tiny-skia sweep shader sunmaz; merkezdeki en temsilî gradyan rengiyle doldur.
                let stops = self.build_stops(color_stops);
                if stops.is_empty() {
                    return None;
                }
                let mid_idx = stops.len() / 2;
                let _ = (c0, start_angle, end_angle, extend, TAU);
                paint.set_color(stops[mid_idx].1);
                Some(paint)
            }
        }
    }

    fn fill_with_mask(&mut self, paint: &Paint<'_>, mask: Option<&Mask>) {
        let Some(top) = self.layers.last_mut() else {
            return;
        };
        let Some(rect) = SkRect::from_xywh(0.0, 0.0, self.width as f32, self.height as f32) else {
            return;
        };
        top.pixmap
            .fill_rect(rect, paint, SkTransform::identity(), mask);
    }
}

impl ColorPainter for SkiaColorPainter<'_> {
    fn push_transform(&mut self, transform: ColrTransform) {
        let next = self.cur_transform().pre_concat(to_sk_transform(transform));
        self.transforms.push(next);
    }

    fn pop_transform(&mut self) {
        if self.transforms.len() > 1 {
            self.transforms.pop();
        }
    }

    fn push_clip_glyph(&mut self, glyph_id: GlyphId) {
        let tf = self.cur_transform();
        if let Some(path) = self.glyph_path(glyph_id) {
            self.push_path_clip(&path, tf);
        } else {
            self.clips.push(self.cur_mask().cloned());
        }
    }

    fn push_clip_box(&mut self, clip_box: skrifa::metrics::BoundingBox) {
        let tf = self.cur_transform();
        let Some(rect) = SkRect::from_ltrb(
            clip_box.x_min.min(clip_box.x_max),
            clip_box.y_min.min(clip_box.y_max),
            clip_box.x_min.max(clip_box.x_max),
            clip_box.y_min.max(clip_box.y_max),
        ) else {
            self.clips.push(self.cur_mask().cloned());
            return;
        };
        let path = PathBuilder::from_rect(rect);
        self.push_path_clip(&path, tf);
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn fill(&mut self, brush: Brush<'_>) {
        let tf = self.cur_transform();
        let Some(paint) = self.make_paint(&brush, tf) else {
            return;
        };
        let mask = self.cur_mask().cloned();
        self.fill_with_mask(&paint, mask.as_ref());
    }

    fn fill_glyph(
        &mut self,
        glyph_id: GlyphId,
        brush_transform: Option<ColrTransform>,
        brush: Brush<'_>,
    ) {
        let tf = self.cur_transform();
        let Some(path) = self.glyph_path(glyph_id) else {
            return;
        };
        let brush_tf = match brush_transform {
            Some(bt) => tf.pre_concat(to_sk_transform(bt)),
            None => tf,
        };
        let Some(paint) = self.make_paint(&brush, brush_tf) else {
            return;
        };
        let mask = self.cur_mask().cloned();
        let Some(top) = self.layers.last_mut() else {
            return;
        };
        top.pixmap
            .fill_path(&path, &paint, FillRule::Winding, tf, mask.as_ref());
    }

    fn push_layer(&mut self, composite_mode: CompositeMode) {
        if self.layers.len() >= MAX_LAYER_DEPTH {
            return;
        }
        let Some(pixmap) = Pixmap::new(self.width, self.height) else {
            return;
        };
        self.layers.push(LayerEntry {
            pixmap,
            mode: map_composite(composite_mode),
            clip_mask: self.cur_mask().cloned(),
        });
    }

    fn pop_layer(&mut self) {
        if self.layers.len() <= 1 {
            return;
        }
        let Some(top) = self.layers.pop() else {
            return;
        };
        let Some(dst) = self.layers.last_mut() else {
            return;
        };
        let paint = tiny_skia::PixmapPaint {
            opacity: 1.0,
            blend_mode: top.mode,
            quality: tiny_skia::FilterQuality::Nearest,
        };
        dst.pixmap.draw_pixmap(
            0,
            0,
            top.pixmap.as_ref(),
            &paint,
            SkTransform::identity(),
            top.clip_mask.as_ref(),
        );
    }
}

struct SkiaPen(PathBuilder);

impl OutlinePen for SkiaPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.0.quad_to(cx0, cy0, x, y);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.cubic_to(cx0, cy0, cx1, cy1, x, y);
    }

    fn close(&mut self) {
        self.0.close();
    }
}

fn to_sk_transform(t: ColrTransform) -> SkTransform {
    SkTransform::from_row(t.xx, t.yx, t.xy, t.yy, t.dx, t.dy)
}

fn map_extend(ext: Extend) -> SpreadMode {
    match ext {
        Extend::Pad | Extend::Unknown => SpreadMode::Pad,
        Extend::Repeat => SpreadMode::Repeat,
        Extend::Reflect => SpreadMode::Reflect,
    }
}

fn map_composite(mode: CompositeMode) -> BlendMode {
    match mode {
        CompositeMode::Clear => BlendMode::Clear,
        CompositeMode::Src => BlendMode::Source,
        CompositeMode::Dest => BlendMode::Destination,
        CompositeMode::SrcOver | CompositeMode::Unknown => BlendMode::SourceOver,
        CompositeMode::DestOver => BlendMode::DestinationOver,
        CompositeMode::SrcIn => BlendMode::SourceIn,
        CompositeMode::DestIn => BlendMode::DestinationIn,
        CompositeMode::SrcOut => BlendMode::SourceOut,
        CompositeMode::DestOut => BlendMode::DestinationOut,
        CompositeMode::SrcAtop => BlendMode::SourceAtop,
        CompositeMode::DestAtop => BlendMode::DestinationAtop,
        CompositeMode::Xor => BlendMode::Xor,
        CompositeMode::Plus => BlendMode::Plus,
        CompositeMode::Screen => BlendMode::Screen,
        CompositeMode::Overlay => BlendMode::Overlay,
        CompositeMode::Darken => BlendMode::Darken,
        CompositeMode::Lighten => BlendMode::Lighten,
        CompositeMode::ColorDodge => BlendMode::ColorDodge,
        CompositeMode::ColorBurn => BlendMode::ColorBurn,
        CompositeMode::HardLight => BlendMode::HardLight,
        CompositeMode::SoftLight => BlendMode::SoftLight,
        CompositeMode::Difference => BlendMode::Difference,
        CompositeMode::Exclusion => BlendMode::Exclusion,
        CompositeMode::Multiply => BlendMode::Multiply,
        CompositeMode::HslHue => BlendMode::Hue,
        CompositeMode::HslSaturation => BlendMode::Saturation,
        CompositeMode::HslColor => BlendMode::Color,
        CompositeMode::HslLuminosity => BlendMode::Luminosity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Wrap};

    #[test]
    fn colrv1_emoji_rasterizes_in_color_when_present() {
        let mut font_system = FontSystem::new();
        let Some(family) = font_system
            .db()
            .faces()
            .find(|f| font_has_colrv1(&font_system, f.id))
            .and_then(|f| f.families.first())
            .map(|(name, _)| name.clone())
        else {
            eprintln!("ATLANDI: COLRv1 yazı tipi kurulu değil");
            return;
        };
        let mut buf = Buffer::new(&mut font_system, Metrics::new(20.0, 24.0));
        buf.set_wrap(Wrap::None);
        buf.set_size(None, None);
        buf.set_text(
            "😀",
            &Attrs::new().family(Family::Name(&family)),
            Shaping::Advanced,
            None,
        );
        buf.shape_until_scroll(&mut font_system, false);
        let run = buf.layout_runs().next().expect("layout run");
        let phys = run
            .glyphs
            .first()
            .expect("emoji glyph")
            .physical((0.0, 0.0), 1.0);
        let rast = rasterize_colrv1_glyph(&mut font_system, phys.cache_key)
            .expect("COLRv1 emoji rasterize edilmeli");
        assert_eq!(rast.kind, AtlasKind::Color);
        assert!(rast.width > 0 && rast.height > 0);
        let colorful = rast
            .pixels
            .chunks_exact(4)
            .filter(|p| p[3] > 128 && p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2]) > 40)
            .count();
        assert!(
            colorful > 10,
            "emoji renkli piksel sayısı çok düşük: {colorful}"
        );
    }
}
