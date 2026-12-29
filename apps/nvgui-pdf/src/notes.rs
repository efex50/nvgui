//! Sayfa uzayındaki notlar raster önbelleğine girmez.
use crate::layout::{DocLayout, PageHit};
use crate::pdf::{Document, SearchHit, normalize_line_endings};
use crate::synctex::Index;
use rmpv::Value;
use std::path::Path;
use tiny_skia::{LineCap, LineJoin, Paint, PathBuilder, PixmapMut, Rect, Stroke, Transform};

const BAD: &str = "Geçersiz PDF işlemi";
const COLORS: [[u8; 3]; 5] = [
    [255, 215, 0],
    [30, 205, 90],
    [250, 64, 90],
    [90, 140, 255],
    [46, 158, 255],
];

fn map<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Map(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
}
fn arrays<const N: usize>(rows: &[[f64; N]]) -> Value {
    Value::Array(
        rows.iter()
            .map(|r| Value::Array(r.iter().copied().map(Value::from).collect()))
            .collect(),
    )
}
fn coords<const N: usize>(v: &Value) -> Result<Vec<[f64; N]>, &'static str> {
    let Some(rows) = v.as_array() else {
        return Err(BAD);
    };
    if rows.len() > 65536 {
        return Err(BAD);
    }
    rows.iter()
        .map(|r| {
            let mut a = [0.; N];
            for (i, x) in a.iter_mut().enumerate() {
                *x = r[i].as_f64().filter(|v| v.abs() < 1e7).ok_or(BAD)?;
            }
            Ok(a)
        })
        .collect()
}

#[derive(Default, Debug, Clone)]
pub struct Mark {
    pub page: usize,
    pub color: usize,
    pub width: f32,
    pub rects: Vec<[f64; 4]>,
    pub points: Vec<[f64; 2]>,
}

impl Mark {
    fn parse(v: &Value) -> Result<Self, &'static str> {
        Ok(Self {
            page: v["page"].as_u64().filter(|p| *p > 0).ok_or(BAD)? as usize,
            color: v["color"].as_u64().unwrap_or(1).clamp(1, 5) as usize,
            width: v["width"]
                .as_f64()
                .filter(|x| x.is_finite())
                .unwrap_or(2.)
                .clamp(0.5, 20.) as f32,
            rects: if v["rects"].is_nil() {
                Vec::new()
            } else {
                coords(&v["rects"])?
            },
            points: if v["points"].is_nil() {
                Vec::new()
            } else {
                coords(&v["points"])?
            },
        })
    }

    fn message(&self, kind: &str, text: String) -> Value {
        map([
            ("type", kind.into()),
            ("page", self.page.into()),
            ("color", self.color.into()),
            ("width", self.width.into()),
            ("text", text.into()),
            ("rects", arrays(&self.rects)),
            ("points", arrays(&self.points)),
        ])
    }
}

#[derive(Default)]
pub struct Tools {
    marks: Vec<Mark>,
    draft: Option<Mark>,
    first: Option<usize>,
    mode: String,
    width: f32,
    color: usize,
    index: Option<Index>,
}

impl Tools {
    fn index(&mut self, path: &Path) -> Result<&Index, &'static str> {
        if self.index.is_none() {
            self.index = Some(Index::load(path)?)
        }
        self.index.as_ref().ok_or(BAD)
    }

    pub fn apply(
        &mut self,
        doc: &Document,
        path: &Path,
        msg: &Value,
        hit: Option<PageHit>,
    ) -> Result<Option<Value>, &'static str> {
        match msg["type"].as_str().ok_or(BAD)? {
            "citation" => {
                return Ok(Some(map([
                    ("type", "citation".into()),
                    ("info", doc.citation_info().into()),
                ])));
            }
            "notes" => {
                let list = msg["items"].as_array().ok_or(BAD)?;
                if list.len() > 16384 {
                    return Err(BAD);
                }
                self.marks = list.iter().map(Mark::parse).collect::<Result<_, _>>()?;
                return Ok(None);
            }
            "tool" => {
                self.mode = msg["mode"].as_str().ok_or(BAD)?.into();
                self.color = msg["color"].as_u64().unwrap_or(1).clamp(1, 4) as usize;
                self.width = msg["width"].as_u64().unwrap_or(2).clamp(1, 20) as f32;
                self.draft = None;
                self.first = None;
                return Ok(None);
            }
            "forward" => {
                let source = Path::new(msg["path"].as_str().ok_or(BAD)?);
                let line = msg["line"].as_u64().ok_or(BAD)? as u32;
                let col = msg["col"].as_u64().ok_or(BAD)? as u32;
                let (page, rects) = self
                    .index(path)?
                    .forward(source, line, col)
                    .ok_or("SyncTeX eşleşmesi yok")?;
                let p = doc.load_page(page - 1).ok_or(BAD)?;
                let (w, h) = p.size().ok_or(BAD)?;
                let mut mark = Mark {
                    page,
                    color: 5,
                    ..Mark::default()
                };
                let [x, y, _, _] = *rects.first().ok_or(BAD)?;
                for [l, t, r, b] in rects {
                    let point = |x: f64, y: f64| {
                        p.device_to_page(
                            (w * 100.) as i32,
                            (h * 100.) as i32,
                            (x * 100.) as i32,
                            (y * 100.) as i32,
                        )
                    };
                    if let (Some(a), Some(b)) = (point(l, t), point(r, b)) {
                        mark.rects.push([a.0, a.1, b.0, b.1]);
                    }
                }
                return Ok(Some(map([
                    ("type", "forward".into()),
                    ("mark", mark.message("sync", String::new())),
                    ("x", (x / f64::from(w)).into()),
                    ("y", (y / f64::from(h)).into()),
                ])));
            }
            "pointer" => {}
            _ => return Err(BAD),
        }
        let action = msg["action"].as_str().ok_or(BAD)?;
        if action == "start" {
            self.draft = None;
            self.first = None;
        }
        let Some(hit) = hit else {
            if action == "end" {
                self.draft = None;
            }
            return if action == "move" {
                Ok(None)
            } else {
                Err("Sayfa üzerinde bir nokta seçin")
            };
        };
        let page = hit.page_index + 1;
        let p = doc.load_page(hit.page_index).ok_or(BAD)?;
        let (x, y) = p
            .device_to_page(hit.page_w, hit.page_h, hit.dev_x, hit.dev_y)
            .ok_or(BAD)?;
        match action {
            "reverse" => {
                self.draft = None;
                let (w, h) = p.size().ok_or(BAD)?;
                let (file, line) = self
                    .index(path)?
                    .reverse(
                        page,
                        f64::from(w) * f64::from(hit.dev_x) / f64::from(hit.page_w),
                        f64::from(h) * f64::from(hit.dev_y) / f64::from(hit.page_h),
                    )
                    .ok_or("SyncTeX eşleşmesi yok")?;
                return Ok(Some(map([
                    ("type", "reverse".into()),
                    ("path", file.to_string_lossy().as_ref().into()),
                    ("line", line.into()),
                ])));
            }
            "erase" => {
                return Ok(Some(map([
                    ("type", "erase".into()),
                    ("page", page.into()),
                    ("x", x.into()),
                    ("y", y.into()),
                ])));
            }
            "start" => {
                self.draft = Some(Mark {
                    page,
                    color: self.color,
                    width: self.width,
                    ..Mark::default()
                })
            }
            "move" | "end" => {}
            _ => return Err(BAD),
        }
        let Some(mark) = self.draft.as_mut() else {
            return Ok(None);
        };
        if page != mark.page {
            if action == "end" {
                self.draft = None;
                return Err("Seçim tek sayfada olmalı");
            }
            return Ok(None);
        }
        let result = match self.mode.as_str() {
            "draw" => {
                if mark.points.len() < 65536 {
                    mark.points.push([x, y])
                }
                (action == "end").then(|| mark.message("draw", String::new()))
            }
            "select" => {
                let text = p.load_text().ok_or("Sayfa metni yok")?;
                if let Some(last) = text.char_at(x, y) {
                    let first = *self.first.get_or_insert(last);
                    let start = first.min(last);
                    let count = first.abs_diff(last) + 1;
                    if count > 65536 {
                        return Err("Seçim çok uzun");
                    }
                    mark.color = 5;
                    mark.rects = text.hit_rects_page(SearchHit { start, count });
                    (action == "end").then(|| {
                        mark.message(
                            "selection",
                            normalize_line_endings(&text.range_text(start, count)),
                        )
                    })
                } else if action == "end" {
                    self.draft = None;
                    return Err("Metin seçilemedi");
                } else {
                    None
                }
            }
            _ => return Err(BAD),
        };
        if action == "end" {
            self.draft = None;
        }
        Ok(result)
    }

    pub fn paint(
        &self,
        doc: &Document,
        layout: &DocLayout,
        scroll: (f32, f32),
        size: (u32, u32),
        buf: &mut [u8],
    ) {
        if self.marks.is_empty() && self.draft.is_none() {
            return;
        }
        let (w, h) = size;
        let Some(mut pix) = PixmapMut::from_bytes(buf, w, h) else {
            return;
        };
        let (sx, sy) = layout.clamp_scroll(scroll.0, scroll.1, w, h);
        let visible = layout.visible_page_range(sy, sy.saturating_add(h));
        for mark in self.marks.iter().chain(self.draft.iter()) {
            let idx = mark.page.saturating_sub(1);
            if !visible.contains(&idx) {
                continue;
            }
            let r = layout.pages[idx];
            let Some(p) = doc.load_page(idx) else {
                continue;
            };
            let (pw, ph) = (r.width as i32, r.height as i32);
            let (dx, dy) = (r.x as f32 - sx as f32, r.y as f32 - sy as f32);
            let [red, green, blue] = COLORS[mark.color.clamp(1, 5) - 1];
            let mut paint = Paint::default();
            paint.set_color_rgba8(red, green, blue, 100);
            for rect in &mark.rects {
                if let Some([l, t, b, d]) = p.page_rect_to_device(pw, ph, *rect)
                    && let Some(box_) =
                        Rect::from_ltrb(dx + l as f32, dy + t as f32, dx + b as f32, dy + d as f32)
                {
                    pix.fill_rect(box_, &paint, Transform::identity(), None);
                }
            }
            if !mark.points.is_empty() {
                let mut path = PathBuilder::new();
                for (i, &[x, y]) in mark.points.iter().enumerate() {
                    if let Some((a, b)) = p.page_to_device(pw, ph, x, y) {
                        let (x, y) = (dx + a.clamp(0, pw) as f32, dy + b.clamp(0, ph) as f32);
                        if i == 0 {
                            path.move_to(x, y)
                        } else {
                            path.line_to(x, y)
                        }
                    }
                }
                paint.set_color_rgba8(red, green, blue, 255);
                if let Some(path) = path.finish() {
                    let stroke = Stroke {
                        width: (mark.width * layout.scale).max(1.),
                        line_join: LineJoin::Round,
                        line_cap: LineCap::Round,
                        ..Stroke::default()
                    };
                    pix.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                }
            }
        }
    }
}
