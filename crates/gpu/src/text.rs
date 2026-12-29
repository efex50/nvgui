//! cosmic-text şekillendirme (hücre başına, ligature kapalı), swash raster ve atlas yerleşimi.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::Mutex;
use std::thread::JoinHandle;

use cosmic_text::{
    Attrs, Buffer, CacheKey, Family, FeatureTag, FontFeatures, FontSystem, Metrics, Shaping, Style,
    SwashCache, SwashContent, Weight, Wrap, fontdb,
};
use nvgui_core::geometry::Size;

use crate::atlas::{AtlasKind, GlyphAtlas, GlyphBitmap};
use crate::colr;
use crate::device::Options;
use crate::emoji;
use crate::fontcache;
use crate::quad::GlyphInstance;

#[derive(Debug, Clone, Copy)]
pub(crate) struct CellMetrics {
    pub(crate) cell: Size,
    pub(crate) baseline: f32,
}

/// Glifin çizilebileceği alan; hücrenin sol üst köşesine göre.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GlyphClip {
    pub(crate) x0: f32,
    pub(crate) y0: f32,
    pub(crate) x1: f32,
    pub(crate) y1: f32,
}

#[derive(Debug, Clone, Copy)]
struct ShapedGlyph {
    cache_key: CacheKey,
    x: i32,
    y: i32,
}

pub(crate) struct TextEngine {
    font_system: FontSystem,
    /// Doluysa `font_system` yalnızca varsayılan aileyi bilir; bkz. `need_all_fonts`.
    full: Option<JoinHandle<FontSystem>>,
    swash: SwashCache,
    scratch: Buffer,
    options: Options,
    default_mono: Option<String>,
    resolved_family: String,
    features: FontFeatures,
    metrics: CellMetrics,
    font_version: u64,
    /// Biçim (kalın, italik) başına küme → glifler; isabet yolu bellek ayırmaz.
    shape_cache: [HashMap<String, Rc<[ShapedGlyph]>>; 4],
    colrv1_fonts: HashMap<fontdb::ID, bool>,
    emoji_family: Option<String>,
}

struct LoadedFonts {
    /// Yalnızca varsayılan ailenin yüzleri; düz metin için yeter ve hemen hazırdır.
    font_system: FontSystem,
    /// Bütün fontlar. İlk yüzleri `font_system`inkilerle aynı kimliktedir.
    full: Option<JoinHandle<FontSystem>>,
    default_mono: Option<String>,
    emoji_family: Option<String>,
}

impl LoadedFonts {
    fn load() -> Self {
        let path = fontcache::default_path();
        let (db, default_mono) = match path.as_deref().and_then(fontcache::load) {
            Some(cached) => (cached.db, cached.default_mono),
            None => Self::scan(path),
        };
        Self::split(&db, default_mono)
    }

    fn split(db: &fontdb::Database, default_mono: Option<String>) -> Self {
        let emoji_family = emoji::color_family(db);
        let (own, rest): (Vec<_>, Vec<_>) =
            fontcache::open_once(db).into_iter().partition(|face| {
                face.families
                    .first()
                    .is_some_and(|(name, _)| Some(name) == default_mono.as_ref())
            });
        let locale = sys_locale::get_locale().unwrap_or_else(|| "en-US".to_owned());
        let mono = default_mono
            .clone()
            .unwrap_or_else(|| "Noto Sans Mono".to_owned());
        let build = move |faces: Vec<fontdb::FaceInfo>| {
            let mut db = fontdb::Database::new();
            for face in faces {
                db.push_face_info(face);
            }
            // `FontSystem::new` ile aynı aileler.
            db.set_sans_serif_family("Open Sans");
            db.set_serif_family("DejaVu Serif");
            db.set_monospace_family(mono.as_str());
            FontSystem::new_with_locale_and_db(locale.clone(), db)
        };
        let small = (!own.is_empty()).then(|| build(own.clone()));
        let all = move || {
            let mut fonts = build(own.into_iter().chain(rest).collect());
            // İlk eşleştirme bütün dosyaları açar; ana thread'i bekletmesin.
            fonts.get_font_matches(&Attrs::new().family(Family::Monospace));
            fonts
        };
        let (font_system, full) = match small {
            Some(small) => {
                let full = std::thread::Builder::new()
                    .name("nvgui-fonts-all".to_owned())
                    .spawn(all)
                    .ok();
                (small, full)
            }
            None => (all(), None),
        };
        Self {
            font_system,
            full,
            default_mono,
            emoji_family,
        }
    }

    fn scan(path: Option<PathBuf>) -> (fontdb::Database, Option<String>) {
        let watched = fontcache::watch();
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let default_mono = resolve_default_monospace(&db);
        if let Some(path) = path {
            fontcache::store(&path, &db, default_mono.as_deref(), &watched);
        }
        (db, default_mono)
    }
}

static PRELOADED: Mutex<Option<JoinHandle<LoadedFonts>>> = Mutex::new(None);

/// Sistem fontlarını arka planda taramaya başlar; sonucu ilk `TextEngine` kullanır.
pub fn preload_fonts() {
    let mut slot = PRELOADED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot.is_none() {
        *slot = std::thread::Builder::new()
            .name("nvgui-fonts".to_owned())
            .spawn(LoadedFonts::load)
            .ok();
    }
}

pub(crate) fn has_family(db: &fontdb::Database, name: &str) -> bool {
    let name = name.trim();
    name.eq_ignore_ascii_case("monospace") || find_family_in_db(db, name).is_some()
}

fn is_default_family(name: &str) -> bool {
    let name = name.trim();
    name.is_empty() || name.eq_ignore_ascii_case("monospace")
}

/// Bütün fontlara geçer. Kimlikler ortak olduğundan önceki glifler geçerli kalır.
fn use_all_fonts(font_system: &mut FontSystem, full: &mut Option<JoinHandle<FontSystem>>) {
    match full.take().map(JoinHandle::join) {
        Some(Ok(all)) => *font_system = all,
        Some(Err(_)) => tracing::error!("font listesi hazırlanamadı"),
        None => {}
    }
}

fn take_fonts() -> LoadedFonts {
    let handle = PRELOADED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    handle
        .and_then(|h| h.join().ok())
        .unwrap_or_else(LoadedFonts::load)
}

impl TextEngine {
    pub(crate) fn new(opts: Options) -> Self {
        let LoadedFonts {
            mut font_system,
            mut full,
            default_mono,
            emoji_family,
        } = take_fonts();
        let swash = SwashCache::new();
        let sanitized = sanitize_options(opts);
        if !is_default_family(&sanitized.font_family) {
            use_all_fonts(&mut font_system, &mut full);
        }
        let resolved_family = resolve_font_family(
            font_system.db(),
            &sanitized.font_family,
            default_mono.as_deref(),
        );
        let features = no_ligature_features();
        let metrics = measure_cell(&mut font_system, &sanitized, &resolved_family, &features);
        let mut scratch = Buffer::new(
            &mut font_system,
            Metrics::new(sanitized.font_px, metrics.cell.height as f32),
        );
        scratch.set_wrap(Wrap::None);
        scratch.set_size(None, None);

        Self {
            font_system,
            full,
            swash,
            scratch,
            options: sanitized,
            default_mono,
            resolved_family,
            features,
            metrics,
            font_version: 1,
            shape_cache: Default::default(),
            colrv1_fonts: HashMap::new(),
            emoji_family,
        }
    }

    pub(crate) fn set_font(&mut self, opts: Options) -> bool {
        let sanitized = sanitize_options(opts);
        if sanitized == self.options {
            return false;
        }
        self.options = sanitized;
        if !is_default_family(&self.options.font_family) {
            use_all_fonts(&mut self.font_system, &mut self.full);
        }
        self.resolved_family = resolve_font_family(
            self.font_system.db(),
            &self.options.font_family,
            self.default_mono.as_deref(),
        );
        self.metrics = measure_cell(
            &mut self.font_system,
            &self.options,
            &self.resolved_family,
            &self.features,
        );
        self.scratch.set_metrics(Metrics::new(
            self.options.font_px,
            self.metrics.cell.height as f32,
        ));
        self.scratch.set_wrap(Wrap::None);
        self.scratch.set_size(None, None);
        self.shape_cache.iter_mut().for_each(HashMap::clear);
        self.font_version = self.font_version.wrapping_add(1);
        true
    }

    pub(crate) fn has_family(&mut self, name: &str) -> bool {
        if !is_default_family(name) {
            use_all_fonts(&mut self.font_system, &mut self.full);
        }
        has_family(self.font_system.db(), name)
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

    /// Tek hücre metin kümesini şekillendirip rasterize eder. İtalik gibi hücreden taşan glifler
    /// `clip` sınırına kadar çizilir.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_cluster(
        &mut self,
        text: &str,
        bold: bool,
        italic: bool,
        cell_x: f32,
        cell_y: f32,
        cell_span: u32,
        clip: GlyphClip,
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

        for sg in shaped.iter() {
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

            if let Some(inst) = clip_glyph(cell_x, cell_y, gx, gy, gw, gh, clip, &bmp, color) {
                match bmp.kind {
                    AtlasKind::Mask => mask_out.push(inst),
                    AtlasKind::Color => color_out.push(inst),
                }
            }
        }
    }

    fn shape_cluster(&mut self, text: &str, bold: bool, italic: bool) -> Rc<[ShapedGlyph]> {
        let style = usize::from(bold) | usize::from(italic) << 1;
        if let Some(cached) = self.shape_cache[style].get(text) {
            return Rc::clone(cached);
        }

        let mut glyphs = self.shape(text, bold, italic);
        // Aranan karakter ya da emoji varsayılan ailede yok: bütün fontlarla yeniden.
        if self.full.is_some()
            && (emoji::wants_color(text) || glyphs.iter().any(|g| g.cache_key.glyph_id == 0))
        {
            use_all_fonts(&mut self.font_system, &mut self.full);
            glyphs = self.shape(text, bold, italic);
        }

        let glyphs: Rc<[ShapedGlyph]> = glyphs.into();
        if self.shape_cache[style].len() > 8192 {
            self.shape_cache[style].clear();
        }
        self.shape_cache[style].insert(text.to_owned(), Rc::clone(&glyphs));
        glyphs
    }

    fn shape(&mut self, text: &str, bold: bool, italic: bool) -> Vec<ShapedGlyph> {
        let emoji = self
            .emoji_family
            .as_deref()
            .filter(|_| emoji::wants_color(text));
        let family = emoji.map_or_else(|| family_from_name(&self.resolved_family), Family::Name);
        let (bold, italic) = (bold && emoji.is_none(), italic && emoji.is_none());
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

        let is_colrv1_font = *self
            .colrv1_fonts
            .entry(cache_key.font_id)
            .or_insert_with(|| colr::font_has_colrv1(&self.font_system, cache_key.font_id));

        if is_colrv1_font
            && let Some(rast) = colr::rasterize_colrv1_glyph(&mut self.font_system, cache_key)
        {
            return atlas.insert(
                device,
                queue,
                tex_bgl,
                glyph_sampler,
                cache_key,
                rast.kind,
                rast.width,
                rast.height,
                rast.left,
                rast.top,
                &rast.pixels,
            );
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

fn fc_match_monospace() -> Option<String> {
    let output = Command::new("fc-match")
        .args(["-f", "%{family[0]}", "monospace"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8(output.stdout).ok()?;
    let trimmed = name.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn find_family_in_db(db: &fontdb::Database, name: &str) -> Option<String> {
    let mut exact: Option<String> = None;
    let mut ci_normal: Option<String> = None;
    let mut ci_any: Option<String> = None;

    for face in db.faces() {
        for (fam, _) in &face.families {
            if fam == name {
                if face.style == Style::Normal && face.weight == Weight::NORMAL {
                    return Some(fam.clone());
                }
                exact.get_or_insert_with(|| fam.clone());
            } else if fam.eq_ignore_ascii_case(name) {
                if face.style == Style::Normal && face.weight == Weight::NORMAL {
                    ci_normal.get_or_insert_with(|| fam.clone());
                } else {
                    ci_any.get_or_insert_with(|| fam.clone());
                }
            }
        }
    }
    exact.or(ci_normal).or(ci_any)
}

fn pick_db_monospace_family(db: &fontdb::Database) -> Option<String> {
    let mut best: Option<(u8, u16, String)> = None;
    for face in db.faces() {
        if !face.monospaced || face.post_script_name.contains("Emoji") {
            continue;
        }
        let Some((fam, _)) = face.families.first() else {
            continue;
        };
        let style_rank = if face.style == Style::Normal { 0 } else { 1 };
        let weight_diff = face.weight.0.abs_diff(Weight::NORMAL.0);
        let candidate = (style_rank, weight_diff, fam.clone());
        if best.as_ref().is_none_or(|cur| candidate < *cur) {
            best = Some(candidate);
        }
    }
    best.map(|(_, _, fam)| fam)
}

fn resolve_default_monospace(db: &fontdb::Database) -> Option<String> {
    if let Some(matched) = fc_match_monospace()
        && let Some(canonical) = find_family_in_db(db, &matched)
    {
        return Some(canonical);
    }
    pick_db_monospace_family(db)
}

fn resolve_font_family(
    db: &fontdb::Database,
    requested: &str,
    default_mono: Option<&str>,
) -> String {
    let trimmed = requested.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("monospace") {
        return default_mono.unwrap_or("monospace").to_owned();
    }
    if let Some(canonical) = find_family_in_db(db, trimmed) {
        return canonical;
    }
    let fallback = default_mono.unwrap_or("monospace");
    tracing::warn!(
        requested = trimmed,
        fallback,
        "bilinmeyen font ailesi; monospace yedeğine düşülüyor"
    );
    fallback.to_owned()
}

fn measure_cell(
    font_system: &mut FontSystem,
    opts: &Options,
    resolved_family: &str,
    features: &FontFeatures,
) -> CellMetrics {
    let font_px = opts.font_px;
    let family = family_from_name(resolved_family);
    let attrs = Attrs::new()
        .family(family)
        .weight(Weight::NORMAL)
        .style(Style::Normal)
        .font_features(features.clone());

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
fn clip_glyph(
    cell_x: f32,
    cell_y: f32,
    gx: f32,
    gy: f32,
    gw: f32,
    gh: f32,
    clip: GlyphClip,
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

    let cx0 = qx0.max(clip.x0);
    let cy0 = qy0.max(clip.y0);
    let cx1 = qx1.min(clip.x1);
    let cy1 = qy1.min(clip.y1);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_family_shapes_like_all_fonts() {
        let mut engine = TextEngine::new(Options::default());
        assert!(engine.full.is_some());
        let shapes = |engine: &mut TextEngine| -> Vec<_> {
            (' '..='~')
                .flat_map(|c| {
                    [
                        (c, false, false),
                        (c, true, false),
                        (c, false, true),
                        (c, true, true),
                    ]
                })
                .map(|(c, bold, italic)| {
                    let glyphs = engine.shape(&c.to_string(), bold, italic);
                    glyphs
                        .iter()
                        .map(|g| (g.cache_key, g.x, g.y))
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        let small = shapes(&mut engine);
        use_all_fonts(&mut engine.font_system, &mut engine.full);
        assert_eq!(small, shapes(&mut engine));
    }

    #[test]
    fn missing_character_switches_to_all_fonts() {
        let mut engine = TextEngine::new(Options::default());
        engine.shape_cluster("a", false, false);
        assert!(engine.full.is_some());
        let glyphs = engine.shape_cluster("漢", false, false);
        assert!(engine.full.is_none());
        assert!(glyphs.iter().all(|g| g.cache_key.glyph_id != 0));
    }

    #[test]
    fn monospace_resolves_m_to_normal_style() {
        let mut engine = TextEngine::new(Options {
            font_family: "monospace".to_owned(),
            font_px: 16.0,
        });
        let shaped = engine.shape_cluster("M", false, false);
        assert!(!shaped.is_empty(), "'M' glifi çözülmeli");
        let face = engine
            .font_system
            .db()
            .face(shaped[0].cache_key.font_id)
            .expect("yüz fontdb'de olmalı");
        assert_eq!(
            face.style,
            Style::Normal,
            "beklenen Normal stil, gelen: {:?} ({})",
            face.style,
            face.post_script_name
        );
        assert_eq!(
            face.weight,
            Weight::NORMAL,
            "beklenen Normal ağırlık, gelen: {:?} ({})",
            face.weight,
            face.post_script_name
        );
    }

    #[test]
    fn emoji_uses_installed_color_font() {
        let mut engine = TextEngine::new(Options {
            font_family: "monospace".to_owned(),
            font_px: 16.0,
        });
        let Some(family) = engine.emoji_family.clone() else {
            eprintln!("ATLANDI: renkli emoji yazı tipi kurulu değil");
            return;
        };
        for bold in [false, true] {
            let shaped = engine.shape_cluster("😀", bold, false);
            assert_eq!(shaped.len(), 1);
            let db = engine.font_system.db();
            let face = db.face(shaped[0].cache_key.font_id).expect("yüz");
            assert!(face.families.iter().any(|(f, _)| *f == family), "{face:?}");
        }
    }

    #[test]
    fn unknown_family_falls_back_to_normal_monospace() {
        let mono = TextEngine::new(Options {
            font_family: "monospace".to_owned(),
            font_px: 16.0,
        });
        let mut unknown = TextEngine::new(Options {
            font_family: "NvguiNoSuchFontFamily_DoesNotExist".to_owned(),
            font_px: 16.0,
        });
        assert_eq!(unknown.resolved_family, mono.resolved_family);
        let shaped = unknown.shape_cluster("M", false, false);
        assert!(!shaped.is_empty(), "yedek fontta 'M' glifi çözülmeli");
        let face = unknown
            .font_system
            .db()
            .face(shaped[0].cache_key.font_id)
            .expect("yüz fontdb'de olmalı");
        assert_eq!(face.style, Style::Normal);
    }
}
