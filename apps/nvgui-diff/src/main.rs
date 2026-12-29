//! `nvgui-diff <eski> <yeni>`: iki resmi ya da PDF'i karşılaştırır; eksik sürüm `-` ile verilir.
//! `--ppm çıktı [--size GxY] [--keys a,b]` GUI olmadan tek kare yazar.
mod document;
mod text;
mod view;

use anyhow::{Context, Result};
use document::{Pair, Source, pairs};
use nvgui_core::{geometry::Size, router::BTN_LEFT};
use nvgui_ipc::{
    client::{CanvasClient, ClientError, Event},
    panel::{self, Panel},
};
use view::{Action, State};

struct Diff {
    old: Source,
    new: Source,
    pages: Vec<Pair>,
    page: usize,
    state: State,
    size: (u32, u32),
    /// Sayfa ve eşik değişmedikçe yüzde yeniden hesaplanmaz.
    percent: Option<(usize, u8, f64)>,
    sent: String,
    error: Option<String>,
}

impl Diff {
    fn open(old: &str, new: &str) -> Self {
        let mut diff = Self {
            old: Source::Missing,
            new: Source::Missing,
            pages: Vec::new(),
            page: 0,
            state: State::new(),
            size: (1, 1),
            percent: None,
            sent: String::new(),
            error: None,
        };
        let loaded = (|| -> Result<()> {
            diff.old = Source::open(old).context("Eski sürüm açılamadı")?;
            diff.new = Source::open(new).context("Yeni sürüm açılamadı")?;
            diff.pages = pairs(&diff.old, &diff.new)?;
            diff.load(0)
        })();
        diff.error = loaded.err().map(|e| format!("{e:#}"));
        diff
    }

    fn load(&mut self, page: usize) -> Result<()> {
        let &(a, b) = self.pages.get(page).context("Sayfa yok")?;
        self.state.a = self.old.page(a)?;
        self.state.b = self.new.page(b)?;
        self.page = page;
        self.percent = None;
        Ok(())
    }

    fn key(&mut self, key: &str) -> bool {
        match self.state.key(key, self.size) {
            Action::None => false,
            Action::Redraw => true,
            Action::Page(step) => {
                let next = self
                    .page
                    .saturating_add_signed(step as isize)
                    .min(self.pages.len().saturating_sub(1));
                if next != self.page {
                    self.error = self.load(next).err().map(|e| format!("{e:#}"));
                }
                true
            }
        }
    }

    fn status(&mut self) -> String {
        let percent = match self.percent {
            Some((page, threshold, value))
                if page == self.page && threshold == self.state.threshold =>
            {
                value
            }
            _ => {
                let value = self.state.percent();
                self.percent = Some((self.page, self.state.threshold, value));
                value
            }
        };
        let missing = match self.pages.get(self.page) {
            Some((None, _)) => Some("old"),
            Some((_, None)) => Some("new"),
            _ => None,
        };
        serde_json::json!({
            "view": self.state.view + 1,
            "percent": (percent * 100.0).round() / 100.0,
            "threshold": self.state.threshold,
            "page": self.page + 1,
            "pages": self.pages.len(),
            "missing": missing,
            "error": self.error,
        })
        .to_string()
    }
}

impl Panel for Diff {
    fn input(&mut self, event: Event, _: &mut CanvasClient) -> Result<bool, ClientError> {
        Ok(match event {
            Event::Message(data) => std::str::from_utf8(&data).is_ok_and(|key| self.key(key)),
            Event::Click { u, v, button } if button == 0 || button == BTN_LEFT => {
                self.state.pointer(u, v, button == BTN_LEFT, self.size);
                true
            }
            _ => false,
        })
    }

    fn prepare(&mut self, size: Size, client: &mut CanvasClient) -> Result<(), ClientError> {
        self.size = (size.width, size.height);
        let status = self.status();
        if status != self.sent {
            client.send_message(status.as_bytes())?;
            self.sent = status;
        }
        Ok(())
    }

    fn draw(&self, size: Size, stride: u32, pixels: &mut [u8]) {
        self.state.render((size.width, size.height), stride, pixels);
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let old = args.next().context("Eski sürüm gerekli")?;
    let new = args.next().context("Yeni sürüm gerekli")?;
    let mut diff = Diff::open(&old, &new);
    let (mut ppm, mut keys, mut size) = (None, String::new(), (800u32, 600u32));
    while let Some(flag) = args.next() {
        let value = args.next().context("Seçenek değeri eksik")?;
        match flag.as_str() {
            "--ppm" => ppm = Some(value),
            "--keys" => keys = value,
            "--size" => {
                let (w, h) = value.split_once('x').context("Boyut GxY olmalı")?;
                size = (
                    w.parse::<u32>()?.clamp(1, 8192),
                    h.parse::<u32>()?.clamp(1, 8192),
                );
            }
            _ => anyhow::bail!("Bilinmeyen seçenek: {flag}"),
        }
    }
    let Some(out) = ppm else {
        panel::run(diff)?;
        return Ok(());
    };
    diff.size = size;
    for key in keys.split(',').filter(|k| !k.is_empty()) {
        diff.key(key);
    }
    let mut data = vec![0; (size.0 * size.1 * 4) as usize];
    diff.state.render(size, size.0 * 4, &mut data);
    let mut file = format!("P6\n{} {}\n255\n", size.0, size.1).into_bytes();
    file.extend(data.chunks_exact(4).flat_map(|p| &p[..3]));
    std::fs::write(out, file)?;
    println!("{}", diff.status());
    Ok(())
}
