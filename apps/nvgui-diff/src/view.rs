//! Karşılaştırma görünümünün durumu ve çizimi. Girdi Lua'dan tuş adı olarak gelir.
use nvgui_image::RasterImage;

pub const GAP: u32 = 4;
const BACK: [u8; 3] = [40, 42, 46];
const LINE: [u8; 3] = [255, 255, 255];
/// Yalnız bu sürümde olan alanın (diğerine göre taşan) boyası.
pub const OVERFLOW: [u8; 3] = [255, 150, 0];
pub const CHANGED: [u8; 3] = [255, 0, 180];

#[derive(Default)]
pub struct State {
    pub a: Option<RasterImage>,
    pub b: Option<RasterImage>,
    /// 0 yan yana, 1 kaydırıcı, 2 fark.
    pub view: u8,
    pub threshold: u8,
    pub zoom: f32,
    /// Görünümün ortasındaki görüntü noktasının, ortak zemin merkezine uzaklığı.
    pub pan: (f32, f32),
    pub slider: f32,
    last: (f32, f32),
}

pub enum Action {
    Redraw,
    Page(i32),
    None,
}

fn at(img: Option<&RasterImage>, x: i64, y: i64) -> Option<[u8; 4]> {
    let img = img?;
    if x < 0 || y < 0 || x >= i64::from(img.width) || y >= i64::from(img.height) {
        return None;
    }
    let i = (y as usize * img.width as usize + x as usize) * 4;
    img.pixels.get(i..i + 4)?.try_into().ok()
}

fn over(p: [u8; 4], x: u32, y: u32) -> [u8; 3] {
    let check = if (x / 8 + y / 8).is_multiple_of(2) {
        205u32
    } else {
        150
    };
    let a = u32::from(p[3]);
    [0, 1, 2].map(|i| ((u32::from(p[i]) * a + check * (255 - a) + 127) / 255) as u8)
}

fn mix(a: [u8; 3], b: [u8; 3], t: u32) -> [u8; 3] {
    [0, 1, 2].map(|i| ((u32::from(a[i]) * (100 - t) + u32::from(b[i]) * t) / 100) as u8)
}

fn differs(a: [u8; 4], b: [u8; 4], threshold: u8) -> bool {
    // Tam saydam piksellerin görünmeyen rengi fark sayılmaz.
    !(a[3] == 0 && b[3] == 0) && a.iter().zip(b).any(|(x, y)| x.abs_diff(y) > threshold)
}

impl State {
    pub fn new() -> Self {
        Self {
            threshold: 16,
            zoom: 1.0,
            slider: 0.5,
            ..Self::default()
        }
    }

    /// İki görüntünün sol üst hizalı ortak zemini.
    pub fn canvas(&self) -> (u32, u32) {
        let dim = |i: &Option<RasterImage>| i.as_ref().map_or((1, 1), |i| (i.width, i.height));
        let (a, b) = (dim(&self.a), dim(&self.b));
        (a.0.max(b.0), a.1.max(b.1))
    }

    /// Değişen piksellerin, iki görüntünün birleşim alanına yüzdesi.
    pub fn percent(&self) -> f64 {
        let (Some(a), Some(b)) = (self.a.as_ref(), self.b.as_ref()) else {
            let only = self.a.as_ref().or(self.b.as_ref());
            let area = only.map_or(0u64, |i| u64::from(i.width) * u64::from(i.height));
            return if area == 0 { 0.0 } else { 100.0 };
        };
        let (ow, oh) = (a.width.min(b.width), a.height.min(b.height));
        let area_a = u64::from(a.width) * u64::from(a.height);
        let area_b = u64::from(b.width) * u64::from(b.height);
        let overlap = u64::from(ow) * u64::from(oh);
        // Taşan alan bütünüyle değişmiş sayılır; yalnız kesişim taranır.
        let total = area_a + (area_b - overlap);
        if total == 0 {
            return 0.0;
        }
        let mut changed = total - overlap;
        for y in 0..i64::from(oh) {
            for x in 0..i64::from(ow) {
                match (at(Some(a), x, y), at(Some(b), x, y)) {
                    (Some(pa), Some(pb)) => changed += u64::from(differs(pa, pb, self.threshold)),
                    (None, None) => {}
                    _ => changed += 1,
                }
            }
        }
        changed as f64 * 100.0 / total as f64
    }

    fn pane_width(&self, w: u32) -> u32 {
        if self.view == 0 {
            (w.saturating_sub(GAP) / 2).max(1)
        } else {
            w.max(1)
        }
    }

    fn scale(&self, w: u32, h: u32) -> f32 {
        let (cw, ch) = self.canvas();
        let fit = (self.pane_width(w) as f32 / cw as f32).min(h as f32 / ch as f32);
        fit.min(1.0) * self.zoom
    }

    fn clamp_pan(&mut self) {
        let (w, h) = self.canvas();
        let (x, y) = (w as f32 / 2.0, h as f32 / 2.0);
        self.pan = (self.pan.0.clamp(-x, x), self.pan.1.clamp(-y, y));
    }

    pub fn key(&mut self, key: &str, size: (u32, u32)) -> Action {
        let step = 40.0 / self.scale(size.0, size.1).max(1e-3);
        match key {
            "1" | "2" | "3" => self.view = key.as_bytes()[0] - b'1',
            "Tab" => self.view = (self.view + 1) % 3,
            "h" if self.view == 1 => self.slider = (self.slider - 0.02).max(0.0),
            "l" if self.view == 1 => self.slider = (self.slider + 0.02).min(1.0),
            "h" | "Left" => self.pan.0 -= step,
            "l" | "Right" => self.pan.0 += step,
            "k" | "Up" => self.pan.1 -= step,
            "j" | "Down" => self.pan.1 += step,
            "J" => return Action::Page(1),
            "K" => return Action::Page(-1),
            "+" if self.view == 2 => self.threshold = self.threshold.saturating_add(4).min(252),
            "-" if self.view == 2 => self.threshold = self.threshold.saturating_sub(4),
            "+" | "z" => self.zoom = (self.zoom * 1.25).min(64.0),
            "-" | "Z" => self.zoom = (self.zoom / 1.25).max(0.1),
            "0" => {
                self.zoom = 1.0;
                self.pan = (0.0, 0.0);
            }
            _ => return Action::None,
        }
        self.clamp_pan();
        Action::Redraw
    }

    /// Canvas tıklaması: `press` yeni basış, değilse sürükleme.
    pub fn pointer(&mut self, u: f32, v: f32, press: bool, size: (u32, u32)) {
        let point = (u * size.0 as f32, v * size.1 as f32);
        if self.view == 1 {
            self.slider = u.clamp(0.0, 1.0);
        } else if !press {
            let scale = self.scale(size.0, size.1).max(1e-3);
            self.pan.0 -= (point.0 - self.last.0) / scale;
            self.pan.1 -= (point.1 - self.last.1) / scale;
            self.clamp_pan();
        }
        self.last = point;
    }

    pub fn render(&self, size: (u32, u32), stride: u32, pixels: &mut [u8]) {
        let (w, h) = size;
        let (cw, ch) = self.canvas();
        let scale = self.scale(w, h);
        let pane = self.pane_width(w);
        let split = (self.slider * w as f32).round() as u32;
        for (y, row) in pixels
            .chunks_exact_mut(stride as usize)
            .take(h as usize)
            .enumerate()
        {
            let y = y as u32;
            let iy = (ch as f32 / 2.0 + self.pan.1 + (y as f32 + 0.5 - h as f32 / 2.0) / scale)
                .floor() as i64;
            for (x, out) in row.chunks_exact_mut(4).take(w as usize).enumerate() {
                let x = x as u32;
                let right = self.view == 0 && x >= pane + GAP;
                let local = if right { x - pane - GAP } else { x };
                let ix = (cw as f32 / 2.0
                    + self.pan.0
                    + (local as f32 + 0.5 - pane as f32 / 2.0) / scale)
                    .floor() as i64;
                let inside = ix >= 0 && iy >= 0 && ix < i64::from(cw) && iy < i64::from(ch);
                let (a, b) = (at(self.a.as_ref(), ix, iy), at(self.b.as_ref(), ix, iy));
                let side = |this: Option<[u8; 4]>, other: Option<[u8; 4]>| match (this, other) {
                    (Some(p), Some(_)) => over(p, x, y),
                    (Some(p), None) => mix(over(p, x, y), OVERFLOW, 45),
                    // Diğer sürümde olup burada olmayan alan: taralı.
                    _ if inside && other.is_some() => {
                        if ((x + y) / 6).is_multiple_of(2) {
                            mix(BACK, OVERFLOW, 45)
                        } else {
                            BACK
                        }
                    }
                    _ => BACK,
                };
                let color = match self.view {
                    0 if x >= pane && !right => LINE,
                    0 if right => side(b, a),
                    0 => side(a, b),
                    1 if x.abs_diff(split) <= 1 => LINE,
                    1 if x < split => side(a, b),
                    1 => side(b, a),
                    _ => match (a, b) {
                        (Some(a), Some(b)) if differs(a, b, self.threshold) => {
                            mix(over(b, x, y), CHANGED, 85)
                        }
                        (Some(_), Some(b)) => {
                            let [r, g, bl] = over(b, x, y).map(u32::from);
                            [((r * 3 + g * 6 + bl) / 30 + 20) as u8; 3]
                        }
                        (None, None) => BACK,
                        _ => OVERFLOW,
                    },
                };
                out[..3].copy_from_slice(&color);
                out[3] = 255;
            }
        }
        // Eksik sürümün bölmesine açıkça yazılır.
        let missing = [(self.a.is_none(), 0), (self.b.is_none(), 1)];
        for (gone, which) in missing {
            if gone {
                let (x0, width) = match self.view {
                    0 => (which * (pane + GAP), pane),
                    1 => {
                        if which == 0 {
                            (0, split)
                        } else {
                            (split, w - split)
                        }
                    }
                    _ => (0, w),
                };
                crate::text::centered("bu sürümde yok", (x0, width, h), stride, pixels);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn solid(w: u32, h: u32, color: [u8; 4]) -> RasterImage {
        RasterImage {
            width: w,
            height: h,
            pixels: color.repeat((w * h) as usize).into(),
        }
    }

    fn draw(s: &State, w: u32, h: u32) -> impl Fn(u32, u32) -> [u8; 3] + use<> {
        let mut data = vec![0; (w * h * 4) as usize];
        s.render((w, h), w * 4, &mut data);
        move |x, y| {
            let i = ((y * w + x) * 4) as usize;
            [data[i], data[i + 1], data[i + 2]]
        }
    }

    #[test]
    fn three_views_and_sizes() {
        let mut s = State::new();
        s.a = Some(solid(100, 100, [255, 0, 0, 255]));
        s.b = Some(solid(100, 50, [0, 0, 255, 255]));
        // Yan yana: bölme 100 piksel, ortak zemin 100x100.
        let p = draw(&s, 204, 100);
        assert_eq!(p(50, 25), [255, 0, 0]);
        assert_eq!(p(154, 25), [0, 0, 255]);
        assert_eq!(p(101, 25), LINE);
        // Sağda olmayan alan taralı, solda fazla olan alan boyalı.
        assert_eq!(p(50, 75), mix([255, 0, 0], OVERFLOW, 45));
        assert!([BACK, mix(BACK, OVERFLOW, 45)].contains(&p(154, 75)));
        assert!((s.percent() - 100.0).abs() < 1e-9);

        s.key("2", (200, 100));
        let p = draw(&s, 200, 100);
        // Kaydırıcı ortada; 100 genişlikli zemin x=50..150 aralığındadır.
        assert_eq!(p(60, 25), [255, 0, 0]);
        assert_eq!(p(140, 25), [0, 0, 255]);
        assert_eq!(p(100, 25), LINE);
        s.key("l", (200, 100));
        assert!((s.slider - 0.52).abs() < 1e-6);
        s.pointer(0.9, 0.5, true, (200, 100));
        assert_eq!(draw(&s, 200, 100)(140, 25), [255, 0, 0]);

        s.key("Tab", (200, 100));
        assert_eq!(s.view, 2);
        let p = draw(&s, 100, 100);
        assert_eq!(p(10, 10), mix([0, 0, 255], CHANGED, 85));
        assert_eq!(p(10, 75), OVERFLOW);
        s.key("Tab", (200, 100));
        assert_eq!(s.view, 0);
    }

    #[test]
    fn threshold_and_percent() {
        let mut s = State::new();
        s.a = Some(solid(10, 10, [100, 100, 100, 255]));
        let mut data = solid(10, 10, [100, 100, 100, 255]).pixels.to_vec();
        for px in data.chunks_exact_mut(4).take(25) {
            px[0] = 120;
        }
        s.b = Some(RasterImage {
            width: 10,
            height: 10,
            pixels: data.into(),
        });
        s.view = 2;
        assert!((s.percent() - 25.0).abs() < 1e-9);
        assert_ne!(draw(&s, 10, 10)(0, 0), draw(&s, 10, 10)(9, 9));
        s.key("+", (10, 10));
        assert_eq!(s.threshold, 20);
        assert_eq!(s.percent(), 0.0);
        // Eşik altında kalan piksel vurgulanmaz, gri çizilir.
        let p = draw(&s, 10, 10)(0, 0);
        assert!(p[0] == p[1] && p[1] == p[2], "{p:?}");
        s.key("-", (10, 10));
        assert!((s.percent() - 25.0).abs() < 1e-9);
    }

    #[test]
    fn matched_zoom_and_pan() {
        let mut data = solid(40, 40, [0, 0, 0, 255]).pixels.to_vec();
        data[(20 * 40 + 30) * 4] = 255;
        let img = RasterImage {
            width: 40,
            height: 40,
            pixels: data.into(),
        };
        let mut s = State::new();
        s.a = Some(img.clone());
        s.b = Some(img);
        for _ in 0..4 {
            s.key("+", (84, 40));
        }
        s.key("l", (84, 40));
        assert!(s.pan.0 > 0.0);
        s.key("h", (84, 40));
        assert!(s.pan.0.abs() < 1e-4);
        s.pointer(0.5, 0.5, true, (84, 40));
        s.pointer(0.4, 0.5, false, (84, 40));
        let p = draw(&s, 84, 40);
        let red = |x0: u32| {
            (0..40)
                .flat_map(|x| (0..40).map(move |y| (x, y)))
                .filter(|&(x, y)| p(x0 + x, y)[0] == 255)
                .collect::<Vec<_>>()
        };
        assert!(!red(0).is_empty());
        assert_eq!(red(0), red(44));
        s.key("0", (84, 40));
        assert_eq!((s.zoom, s.pan), (1.0, (0.0, 0.0)));
    }

    #[test]
    fn missing_side_says_so() {
        let mut s = State::new();
        s.a = Some(solid(200, 100, [10, 20, 30, 255]));
        let p = draw(&s, 404, 100);
        let white = (204..404)
            .flat_map(|x| (40..60).map(move |y| (x, y)))
            .filter(|&(x, y)| p(x, y) == [255; 3])
            .count();
        assert!(white > 100, "{white}");
        assert!((s.percent() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn percent_cross_shapes_fast() {
        let mut s = State::new();
        s.a = Some(solid(65536, 1, [10, 20, 30, 255]));
        s.b = Some(solid(1, 65536, [10, 20, 30, 255]));
        let expected = 131_070.0 * 100.0 / 131_071.0;
        assert!((s.percent() - expected).abs() < 1e-9);
        s.b = Some(solid(1, 65536, [200, 20, 30, 255]));
        assert!((s.percent() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn percent_missing_and_empty_sides() {
        let mut s = State::new();
        assert_eq!(s.percent(), 0.0);
        s.a = Some(solid(0, 0, [0, 0, 0, 255]));
        assert_eq!(s.percent(), 0.0);
        s.a = Some(solid(2, 3, [10, 20, 30, 255]));
        assert_eq!(s.percent(), 100.0);
        s.a = None;
        s.b = Some(solid(2, 3, [10, 20, 30, 255]));
        assert_eq!(s.percent(), 100.0);
        s.a = Some(solid(0, 5, [0, 0, 0, 255]));
        s.b = Some(solid(5, 0, [0, 0, 0, 255]));
        assert_eq!(s.percent(), 0.0);
    }

    #[test]
    fn percent_partial_overlap() {
        let mut s = State::new();
        s.a = Some(solid(4, 4, [10, 10, 10, 255]));
        s.b = Some(solid(2, 6, [10, 10, 10, 255]));
        assert!((s.percent() - 60.0).abs() < 1e-9);
        let mut data = solid(2, 6, [10, 10, 10, 255]).pixels.to_vec();
        data[0] = 200;
        data[(3 * 2 + 1) * 4] = 200;
        s.b = Some(RasterImage {
            width: 2,
            height: 6,
            pixels: data.into(),
        });
        assert!((s.percent() - 70.0).abs() < 1e-9);
        std::mem::swap(&mut s.a, &mut s.b);
        assert!((s.percent() - 70.0).abs() < 1e-9);
    }
}
