use anyhow::{Context, Result, ensure};
use nvgui_image::{
    DecodedAsset, RasterImage,
    decode::{LoadedPayload, probe_dimensions},
    load_image_from_path,
};
use nvgui_pdf::pdf::{Document, Library};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    sync::Arc,
};

pub enum Source {
    Missing,
    Image(RasterImage),
    Pdf(Document, Vec<(f32, f32)>),
}
pub type Pair = (Option<usize>, Option<usize>);

fn check(w: u32, h: u32) -> Result<()> {
    ensure!(
        w > 0
            && h > 0
            && w <= 65536
            && h <= 65536
            && u64::from(w) * u64::from(h) <= 64 * 1024 * 1024,
        "Karşılaştırma boyutu sınırı aşıldı"
    );
    Ok(())
}
/// Tek ayırmayla dolu tampon; sonradan `Arc`a kopyalanmaz.
fn buffer(width: u32, height: u32) -> Arc<[u8]> {
    std::iter::repeat_n(255, width as usize * height as usize * 4).collect()
}
impl Source {
    pub fn open(name: &str) -> Result<Self> {
        if name == "-" {
            return Ok(Self::Missing);
        }
        let path = Path::new(name);
        if name.to_ascii_lowercase().ends_with(".pdf") {
            let doc = Library::load()?.open_file(path, None)?;
            let sizes = doc.page_sizes_pt();
            ensure!(!sizes.is_empty(), "PDF boş");
            return Ok(Self::Pdf(doc, sizes));
        }
        // Sınır aşan resim belleğe açılmadan reddedilir.
        if let Some((w, h)) = probe_dimensions(path).map_err(anyhow::Error::msg)? {
            check(w, h)?;
        }
        let loaded = load_image_from_path(path).map_err(anyhow::Error::msg)?;
        check(loaded.width, loaded.height)?;
        let image = match loaded.payload {
            LoadedPayload::Streaming(s) => s.current.image,
            LoadedPayload::Cached(asset) => match &*asset {
                DecodedAsset::Static(r) => r.clone(),
                DecodedAsset::Animated(a) => a.frames.first().context("Kare yok")?.image.clone(),
                DecodedAsset::Svg(svg) => {
                    let (width, height) = (svg.int_width, svg.int_height);
                    check(width, height)?;
                    let mut pix =
                        resvg::tiny_skia::Pixmap::new(width, height).context("SVG çizilemedi")?;
                    resvg::render(
                        &svg.tree,
                        resvg::tiny_skia::Transform::identity(),
                        &mut pix.as_mut(),
                    );
                    let mut data = buffer(width, height);
                    let out = Arc::get_mut(&mut data).context("Tampon paylaşılmış")?;
                    for (dst, p) in out.chunks_exact_mut(4).zip(pix.pixels()) {
                        let c = p.demultiply();
                        dst.copy_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
                    }
                    RasterImage {
                        width,
                        height,
                        pixels: data,
                    }
                }
            },
        };
        Ok(Self::Image(image))
    }
    fn len(&self) -> usize {
        match self {
            Self::Missing => 0,
            Self::Image(_) => 1,
            Self::Pdf(_, sizes) => sizes.len(),
        }
    }
    pub fn page(&self, num: Option<usize>) -> Result<Option<RasterImage>> {
        let Some(i) = num else { return Ok(None) };
        match self {
            Self::Missing => Ok(None),
            Self::Image(img) => Ok(Some(img.clone())),
            Self::Pdf(doc, sizes) => {
                let &(w, h) = sizes.get(i).context("Sayfa yok")?;
                let (width, height) = ((w * 2.).round() as u32, (h * 2.).round() as u32);
                check(width, height)?;
                let mut data = buffer(width, height);
                let out = Arc::get_mut(&mut data).context("Tampon paylaşılmış")?;
                let page = doc.load_page(i).context("Sayfa açılamadı")?;
                ensure!(
                    page.render_region(out, width, height, width * 4, 0, 0, width, height),
                    "Sayfa çizilemedi"
                );
                Ok(Some(RasterImage {
                    width,
                    height,
                    pixels: data,
                }))
            }
        }
    }
    fn fingerprints(&self) -> Result<Vec<u64>> {
        let Self::Pdf(doc, sizes) = self else {
            return Ok(Vec::new());
        };
        (0..sizes.len())
            .map(|i| {
                let page = doc.load_page(i).context("Sayfa okunamadı")?;
                let mut hash = DefaultHasher::new();
                let text = page.load_text().map(|t| t.full_text()).unwrap_or_default();
                if text.trim().is_empty() {
                    let mut data = [0; 32 * 32 * 4];
                    ensure!(
                        page.render_region(&mut data, 32, 32, 128, 0, 0, 32, 32),
                        "Özet çizilemedi"
                    );
                    data.hash(&mut hash);
                } else {
                    text.trim().hash(&mut hash)
                }
                Ok(hash.finish())
            })
            .collect()
    }
}
pub fn pairs(a: &Source, b: &Source) -> Result<Vec<Pair>> {
    let (n, m) = (a.len(), b.len());
    ensure!(n + m > 0, "Her iki sürüm de eksik");
    if n == m || !matches!((a, b), (Source::Pdf(..), Source::Pdf(..))) {
        return Ok((0..n.max(m))
            .map(|i| ((i < n).then_some(i), (i < m).then_some(i)))
            .collect());
    }
    Ok(align(&a.fingerprints()?, &b.fingerprints()?))
}

// Ortak sayfalar arası değişmiş sayfaları sırayla eşle. Uzun belgede tablo yerine
// sonraki ortak özeti sınırlı bir aralıkta ara.
fn align(a: &[u64], b: &[u64]) -> Vec<Pair> {
    let (mut i, mut j) = (0, 0);
    let mut rows = Vec::new();
    while i < a.len() || j < b.len() {
        let (mut left, mut right) = (i < a.len(), j < b.len());
        if left && right && a[i] != b[j] {
            let window = (a.len() - i)
                .abs_diff(b.len() - j)
                .saturating_add(16)
                .min(4096);
            let skip_a = a[i..].iter().take(window).position(|x| *x == b[j]);
            let skip_b = b[j..].iter().take(window).position(|x| *x == a[i]);
            match (skip_a, skip_b) {
                (Some(x), Some(y)) if x == y => {}
                (Some(x), Some(y)) if x < y => right = false,
                (_, Some(_)) => left = false,
                (Some(_), None) => right = false,
                _ => {}
            }
        }
        rows.push((left.then_some(i), right.then_some(j)));
        i += usize::from(left);
        j += usize::from(right);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inserted_and_changed_pages() {
        assert_eq!(
            align(&[1, 2, 3, 4], &[1, 9, 2, 8, 4]),
            vec![
                (Some(0), Some(0)),
                (None, Some(1)),
                (Some(1), Some(2)),
                (Some(2), Some(3)),
                (Some(3), Some(4))
            ]
        );
        assert_eq!(align(&[2, 1], &[1])[0], (Some(0), None));
    }
}
