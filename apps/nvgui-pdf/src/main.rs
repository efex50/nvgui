//! `nvgui-pdf`: `nvgui` için PDFium tabanlı PDF görüntüleyici canvas üreticisi.
//!
//! Kullanım:
//!   `nvgui-pdf [dosya]`
//!   `nvgui-pdf <dosya> --ppm <çıktı.ppm> --size WxH [--zoom z] [--page n] [--password p]`

use nvgui_core::frame::{AlphaMode, PixelFormat};
use nvgui_core::geometry::{PixelRect, Size};
use nvgui_ipc::client::{CanvasClient, ClientError, Event};
use nvgui_ipc::shm::MAX_DIM;
use nvgui_pdf::cache::{PageCache, write_ppm};
use nvgui_pdf::keys::{KeyAction, key_action};
use nvgui_pdf::layout::DocLayout;
use nvgui_pdf::pdf::Library;
use nvgui_pdf::protocol::{InboundMsg, OutboundMsg, decode_inbound, encode_outbound};
use nvgui_pdf::worker::{MatchJump, PdfWorker, WorkerEvent};
use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

const DEFAULT_SIZE: Size = Size {
    width: 800,
    height: 600,
};
const SLOTS: u32 = 2;
const POLL_BUSY: Duration = Duration::from_millis(12);
const POLL_IDLE: Duration = Duration::from_millis(200);

struct Args {
    file: Option<PathBuf>,
    ppm: Option<PathBuf>,
    size: Size,
    zoom: f32,
    page: usize,
    password: Option<String>,
}

fn parse_size(raw: &str) -> Result<Size, String> {
    let (w_str, h_str) = raw
        .split_once('x')
        .or_else(|| raw.split_once('X'))
        .ok_or_else(|| format!("geçersiz --size değeri: {raw} (beklenen: WxH)"))?;
    let width: u32 = w_str
        .parse()
        .map_err(|_| format!("geçersiz genişlik: {w_str}"))?;
    let height: u32 = h_str
        .parse()
        .map_err(|_| format!("geçersiz yükseklik: {h_str}"))?;
    if width == 0 || height == 0 || width > MAX_DIM || height > MAX_DIM {
        return Err(format!(
            "boyut sınır dışı: {width}x{height} (1..={MAX_DIM})"
        ));
    }
    Ok(Size { width, height })
}

fn usage() -> &'static str {
    "kullanım: nvgui-pdf [dosya] [--ppm <çıktı> --size WxH [--zoom z] [--page n] [--password p]]"
}

fn parse_args<I: IntoIterator<Item = String>>(iter: I) -> Result<Args, String> {
    let mut file: Option<PathBuf> = None;
    let mut ppm: Option<PathBuf> = None;
    let mut size = DEFAULT_SIZE;
    let mut zoom = 1.0f32;
    let mut page = 1usize;
    let mut password: Option<String> = None;

    let mut args = iter.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ppm" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--ppm için çıktı yolu gerekli".to_owned())?;
                ppm = Some(PathBuf::from(val));
            }
            "--size" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--size için WxH gerekli".to_owned())?;
                size = parse_size(&val)?;
            }
            "--zoom" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--zoom için sayısal çarpan gerekli".to_owned())?;
                let parsed: f32 = val
                    .parse()
                    .map_err(|_| format!("geçersiz --zoom değeri: {val}"))?;
                if !parsed.is_finite() || parsed <= 0.0 {
                    return Err("--zoom pozitif sonlu bir sayı olmalı".into());
                }
                zoom = parsed;
            }
            "--page" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--page için sayfa numarası gerekli".to_owned())?;
                let parsed: usize = val
                    .parse()
                    .map_err(|_| format!("geçersiz --page değeri: {val}"))?;
                if parsed == 0 {
                    return Err("--page 1 veya daha büyük olmalı".into());
                }
                page = parsed;
            }
            "--password" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--password için parola gerekli".to_owned())?;
                password = Some(val);
            }
            "--help" | "-h" => return Err(usage().into()),
            other if other.starts_with('-') => {
                return Err(format!("bilinmeyen seçenek: {other}"));
            }
            path => {
                if file.is_some() {
                    return Err(format!("fazla dosya argümanı: {path}"));
                }
                file = Some(PathBuf::from(path));
            }
        }
    }

    Ok(Args {
        file,
        ppm,
        size,
        zoom,
        page,
        password,
    })
}

fn absolutize(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    env::current_dir()
        .map(|cwd| cwd.join(path))
        .map_err(|e| format!("çalışma dizini okunamadı: {e}"))
}

fn clamp_size(size: Size) -> Size {
    Size {
        width: size.width.clamp(1, MAX_DIM),
        height: size.height.clamp(1, MAX_DIM),
    }
}

fn send_msg(client: &mut CanvasClient, msg: &OutboundMsg) -> Result<(), ClientError> {
    match encode_outbound(msg) {
        Ok(bytes) => client.send_message(&bytes),
        Err(err) => {
            eprintln!("nvgui-pdf: mesaj kodlanamadı: {err}");
            Ok(())
        }
    }
}

fn run_ppm(args: &Args, out_path: &Path) -> Result<(), String> {
    let file = args
        .file
        .as_deref()
        .ok_or_else(|| "--ppm kipi için PDF dosyası gerekli".to_owned())?;
    let lib = Library::load().map_err(|e| e.to_string())?;
    let doc = lib
        .open_file(file, args.password.as_deref())
        .map_err(|e| e.to_string())?;
    let sizes = doc.page_sizes_pt();
    let layout = DocLayout::compute(&sizes, args.size.width, args.zoom);
    let scroll_y = layout.page_frac_to_scroll_y(args.page, 0.0).unwrap_or(0.0);
    let stride = args.size.width * 4;
    let mut buf = vec![0u8; stride as usize * args.size.height as usize];
    let mut cache = PageCache::default();
    let empty_hl = HashMap::new();
    cache.render_viewport(
        &doc,
        1,
        &layout,
        0.0,
        scroll_y,
        args.size.width,
        args.size.height,
        &empty_hl,
        &mut buf,
        stride,
    );
    write_ppm(out_path, &buf, args.size.width, args.size.height)
        .map_err(|e| format!("PPM yazılamadı ({}): {e}", out_path.display()))
}

#[derive(Clone, Copy)]
struct Anchor {
    page: usize,
    frac: f32,
}

#[derive(Clone, Copy)]
struct PendingGoto {
    after_open_id: u64,
    page: usize,
    frac: f32,
}

struct LiveState {
    client: CanvasClient,
    worker: PdfWorker,
    size: Size,
    visible: bool,
    scroll_x: f32,
    scroll_y: f32,
    zoom: f32,
    has_viewport: bool,
    doc_gen: u64,
    page_sizes_pt: Vec<(f32, f32)>,
    layout: Option<DocLayout>,
    last_content_size: Option<Size>,
    last_reported_page: Option<(usize, i32, i32)>,
    last_anchor: Option<Anchor>,
    pending_open_id: Option<u64>,
    pending_goto: Option<PendingGoto>,
    latest_search_id: u64,
    dirty: bool,
    waiting_frame: bool,
}

impl LiveState {
    fn update_layout(&mut self) {
        if self.doc_gen == 0 {
            return;
        }
        let new_layout = DocLayout::compute(&self.page_sizes_pt, self.size.width, self.zoom);
        if self.last_content_size != Some(new_layout.content_size) {
            let _ = self.client.content_size(new_layout.content_size);
            self.last_content_size = Some(new_layout.content_size);
        }
        self.layout = Some(new_layout);
    }

    fn report_page_if_changed(&mut self) {
        let Some(ref layout) = self.layout else {
            return;
        };
        let Some((page, frac)) = layout.top_page_and_frac(
            self.scroll_x,
            self.scroll_y,
            self.size.width,
            self.size.height,
        ) else {
            return;
        };
        let scale = layout.dpi_scale();
        self.last_anchor = Some(Anchor { page, frac });
        let key = (
            page,
            (frac * 1000.0).round() as i32,
            (scale * 1000.0).round() as i32,
        );
        if self.last_reported_page != Some(key) {
            self.last_reported_page = Some(key);
            let _ = send_msg(&mut self.client, &OutboundMsg::Page { page, frac, scale });
        }
    }

    fn request_scroll_to_anchor(&mut self, anchor: Anchor) {
        let Some(ref layout) = self.layout else {
            return;
        };
        let Some(raw_y) = layout.page_frac_to_scroll_y(anchor.page, anchor.frac) else {
            return;
        };
        let max_y = layout.content_size.height.saturating_sub(self.size.height) as f32;
        let desired_y = raw_y.clamp(0.0, max_y);
        if (desired_y - self.scroll_y).abs() > 1.0 {
            let _ = send_msg(&mut self.client, &OutboundMsg::Scroll { y: desired_y });
        }
    }

    fn try_apply_pending_goto(&mut self) {
        if self.pending_open_id.is_some() || !self.has_viewport {
            return;
        }
        let Some(goto) = self.pending_goto else {
            return;
        };
        if self.layout.is_none() {
            return;
        }
        self.pending_goto = None;
        let anchor = Anchor {
            page: goto.page,
            frac: goto.frac,
        };
        self.last_anchor = Some(anchor);
        self.request_scroll_to_anchor(anchor);
    }

    fn scroll_if_match_hidden(&mut self, jump: MatchJump) {
        let Some(ref layout) = self.layout else {
            return;
        };
        let Some(target_y) = layout.page_frac_to_scroll_y(jump.page, jump.frac) else {
            return;
        };
        let (_, vy) = layout.clamp_scroll(
            self.scroll_x,
            self.scroll_y,
            self.size.width,
            self.size.height,
        );
        let top = vy as f32;
        let bot = top + self.size.height as f32;
        let margin = (self.size.height as f32 * 0.12).min(48.0);
        if target_y < top + margin || target_y > bot - margin {
            let max_y = layout.content_size.height.saturating_sub(self.size.height) as f32;
            // Sayfa başındaki eşleşmede önceki sayfanın kuyruğunu gösterme.
            let page_top = layout.page_frac_to_scroll_y(jump.page, 0.0).unwrap_or(0.0);
            let desired_y = (target_y - self.size.height as f32 * 0.35)
                .max(page_top)
                .clamp(0.0, max_y);
            let _ = send_msg(&mut self.client, &OutboundMsg::Scroll { y: desired_y });
        }
    }

    fn handle_worker_event(&mut self, ev: WorkerEvent) -> Result<(), String> {
        match ev {
            WorkerEvent::Tool { doc_gen, data } => {
                if doc_gen == self.doc_gen && self.pending_open_id.is_none() {
                    send_msg(&mut self.client, &OutboundMsg::Tool(data))
                        .map_err(|e| e.to_string())?;
                }
            }
            WorkerEvent::Loaded {
                fingerprint,
                id,
                doc_gen,
                path,
                is_reload,
                page_sizes_pt,
                title,
                ms,
            } => {
                if self.pending_open_id == Some(id) {
                    self.pending_open_id = None;
                }
                let pages = page_sizes_pt.len();
                self.doc_gen = doc_gen;
                self.page_sizes_pt = page_sizes_pt;
                self.last_reported_page = None;
                self.update_layout();
                self.dirty = true;
                self.waiting_frame = false;

                let _ = send_msg(
                    &mut self.client,
                    &OutboundMsg::Loaded {
                        fingerprint,
                        id,
                        path,
                        pages,
                        title,
                        ms,
                    },
                );

                if self.pending_goto.is_some() {
                    self.try_apply_pending_goto();
                } else if is_reload {
                    if let Some(anchor) = self.last_anchor {
                        self.request_scroll_to_anchor(anchor);
                    }
                } else {
                    self.last_anchor = Some(Anchor { page: 1, frac: 0.0 });
                    if self.has_viewport && self.scroll_y > 0.5 {
                        let _ = send_msg(&mut self.client, &OutboundMsg::Scroll { y: 0.0 });
                    }
                }
                self.report_page_if_changed();
            }
            WorkerEvent::OpenError {
                id,
                path,
                kind,
                message,
                cleared,
            } => {
                if let Some(doc_gen) = cleared {
                    self.doc_gen = doc_gen;
                    self.page_sizes_pt.clear();
                    self.last_reported_page = None;
                    self.last_anchor = None;
                    self.update_layout();
                    self.dirty = true;
                    self.waiting_frame = false;
                }
                if self.pending_open_id == Some(id) {
                    self.pending_open_id = None;
                }
                if self.pending_goto.is_some_and(|g| g.after_open_id == id) {
                    self.pending_goto = None;
                }
                let _ = send_msg(
                    &mut self.client,
                    &OutboundMsg::Error {
                        id,
                        path,
                        kind,
                        message,
                    },
                );
            }
            WorkerEvent::Frame(frame) => {
                self.waiting_frame = false;
                let matches_current = frame.doc_gen == self.doc_gen
                    && frame.seq == self.worker.latest_render_seq()
                    && frame.width == self.size.width
                    && frame.height == self.size.height;
                if !matches_current {
                    self.worker.recycle_buffer(frame.pixels);
                    return Ok(());
                }
                match self.client.acquire(Some(Duration::from_millis(50))) {
                    Ok(Some(mut slot)) => {
                        let dst_stride = slot.stride() as usize;
                        let dst = slot.pixels_mut();
                        let src_stride = frame.width as usize * 4;
                        for row in 0..frame.height as usize {
                            let src_off = row * src_stride;
                            let dst_off = row * dst_stride;
                            if let (Some(s), Some(d)) = (
                                frame.pixels.get(src_off..src_off + src_stride),
                                dst.get_mut(dst_off..dst_off + src_stride),
                            ) {
                                d.copy_from_slice(s);
                            }
                        }
                        self.worker.recycle_buffer(frame.pixels);
                        match slot.present(vec![PixelRect {
                            x: 0,
                            y: 0,
                            width: frame.width,
                            height: frame.height,
                        }]) {
                            Ok(()) => {}
                            Err(ClientError::Closed) => return Err("closed".into()),
                            Err(e) => return Err(e.to_string()),
                        }
                    }
                    Ok(None) => {
                        self.worker.recycle_buffer(frame.pixels);
                        self.dirty = true;
                    }
                    Err(ClientError::Closed) => {
                        self.worker.recycle_buffer(frame.pixels);
                        return Err("closed".into());
                    }
                    Err(e) => {
                        self.worker.recycle_buffer(frame.pixels);
                        return Err(e.to_string());
                    }
                }
            }
            WorkerEvent::Matches {
                id,
                query,
                count,
                current,
                done,
                jump,
                matched_page,
                selection_changed,
            } => {
                if id < self.latest_search_id {
                    return Ok(());
                }
                let _ = send_msg(
                    &mut self.client,
                    &OutboundMsg::Matches {
                        id,
                        query,
                        count,
                        current,
                        done,
                    },
                );
                if selection_changed {
                    self.dirty = true;
                } else if let (Some(page_idx), Some(layout)) = (matched_page, self.layout.as_ref())
                {
                    let (_, vy0) = layout.clamp_scroll(
                        self.scroll_x,
                        self.scroll_y,
                        self.size.width,
                        self.size.height,
                    );
                    let range =
                        layout.visible_page_range(vy0, vy0.saturating_add(self.size.height));
                    if range.contains(&page_idx) {
                        self.dirty = true;
                    }
                }
                if let Some(target) = jump {
                    self.scroll_if_match_hidden(target);
                }
            }
            WorkerEvent::Outline { items } => {
                let _ = send_msg(&mut self.client, &OutboundMsg::Outline { items });
            }
            WorkerEvent::Text { page, text } => {
                let _ = send_msg(&mut self.client, &OutboundMsg::Text { page, text });
            }
            WorkerEvent::Links { page, items } => {
                let _ = send_msg(&mut self.client, &OutboundMsg::Links { page, items });
            }
            WorkerEvent::InternalLink {
                doc_gen,
                page,
                frac,
            } => {
                if doc_gen == self.doc_gen {
                    self.request_scroll_to_anchor(Anchor {
                        page,
                        frac: frac.unwrap_or(0.0),
                    });
                }
            }
            WorkerEvent::OpenUrl { url } => {
                let _ = send_msg(&mut self.client, &OutboundMsg::OpenUrl { url });
            }
        }
        Ok(())
    }

    fn handle_inbound(&mut self, msg: InboundMsg) {
        match msg {
            InboundMsg::Tool(data) => {
                let reverse = data["action"].as_str() == Some("reverse");
                let pos = data["u"]
                    .as_f64()
                    .zip(data["v"].as_f64())
                    .or_else(|| reverse.then_some((0.5, 0.5)));
                let hit = pos.and_then(|(u, v)| {
                    self.layout.as_ref()?.hit_test(
                        u as f32,
                        v as f32,
                        self.scroll_x,
                        self.scroll_y,
                        self.size.width,
                        self.size.height,
                    )
                });
                self.worker.tool(self.doc_gen, data, hit);
                self.dirty = true;
            }
            InboundMsg::Open { id, path, password } => {
                self.pending_open_id = Some(id);
                self.pending_goto = None;
                self.worker.open(id, PathBuf::from(path), password);
            }
            InboundMsg::Goto { page, frac } => {
                let clean_frac = frac.unwrap_or(0.0).clamp(0.0, 1.0);
                if self.pending_open_id.is_some() || !self.has_viewport || self.layout.is_none() {
                    let after_open_id = self.pending_open_id.unwrap_or(0);
                    self.pending_goto = Some(PendingGoto {
                        after_open_id,
                        page,
                        frac: clean_frac,
                    });
                } else {
                    let anchor = Anchor {
                        page,
                        frac: clean_frac,
                    };
                    self.last_anchor = Some(anchor);
                    self.request_scroll_to_anchor(anchor);
                }
            }
            InboundMsg::Search { id, query } => {
                if id < self.latest_search_id {
                    return;
                }
                self.latest_search_id = id;
                let start_page = self
                    .layout
                    .as_ref()
                    .and_then(|l| {
                        l.top_page_and_frac(
                            self.scroll_x,
                            self.scroll_y,
                            self.size.width,
                            self.size.height,
                        )
                    })
                    .map_or(0, |(p, _)| p.saturating_sub(1));
                self.worker.search(id, query, start_page);
            }
            InboundMsg::SearchStep { dir } => {
                self.worker.search_step(dir);
            }
            InboundMsg::Outline => self.worker.request_outline(),
            InboundMsg::Text { page } => self.worker.request_text(page),
            InboundMsg::Links { page } => self.worker.request_links(page),
        }
    }
}

fn run_live(args: &Args) -> Result<(), String> {
    let mut client = CanvasClient::connect_from_env().map_err(|e| e.to_string())?;
    let worker = PdfWorker::spawn_default();
    let size = DEFAULT_SIZE;

    client
        .configure(
            size.width,
            size.height,
            PixelFormat::Rgba8,
            AlphaMode::Opaque,
            SLOTS,
        )
        .map_err(|e| e.to_string())?;

    let mut state = LiveState {
        client,
        worker,
        size,
        visible: true,
        scroll_x: 0.0,
        scroll_y: 0.0,
        zoom: 1.0,
        has_viewport: false,
        doc_gen: 0,
        page_sizes_pt: Vec::new(),
        layout: None,
        last_content_size: None,
        last_reported_page: None,
        last_anchor: None,
        pending_open_id: None,
        pending_goto: None,
        latest_search_id: 0,
        dirty: false,
        waiting_frame: false,
    };

    if let Some(ref file) = args.file {
        let abs = absolutize(file)?;
        state.pending_open_id = Some(0);
        state.worker.open(0, abs, args.password.clone());
    }

    loop {
        while let Some(ev) = state.worker.try_recv() {
            if let Err(msg) = state.handle_worker_event(ev) {
                if msg == "closed" {
                    return Ok(());
                }
                return Err(msg);
            }
        }

        if state.dirty
            && state.visible
            && (!state.waiting_frame || !state.worker.has_pending())
            && let Some(layout) = state.layout.clone()
        {
            state.worker.request_render(
                state.doc_gen,
                layout,
                state.scroll_x,
                state.scroll_y,
                state.size.width,
                state.size.height,
            );
            state.dirty = false;
            state.waiting_frame = true;
        }

        let wait = if state.worker.has_pending()
            || state.waiting_frame
            || (state.dirty && state.visible)
        {
            Some(POLL_BUSY)
        } else {
            Some(POLL_IDLE)
        };

        let event = match state.client.poll_event(wait) {
            Ok(ev) => ev,
            Err(ClientError::Closed) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };

        match event {
            Some(Event::Resized { size: new_size, .. }) => {
                let clamped = clamp_size(new_size);
                if clamped != state.size {
                    let saved_anchor = state.last_anchor;
                    state.size = clamped;
                    if let Err(e) = state.client.configure(
                        state.size.width,
                        state.size.height,
                        PixelFormat::Rgba8,
                        AlphaMode::Opaque,
                        SLOTS,
                    ) {
                        return match e {
                            ClientError::Closed => Ok(()),
                            other => Err(other.to_string()),
                        };
                    }
                    state.update_layout();
                    if state.pending_goto.is_none()
                        && let Some(anchor) = saved_anchor
                    {
                        state.request_scroll_to_anchor(anchor);
                    }
                    state.report_page_if_changed();
                    state.dirty = true;
                }
            }
            Some(Event::Visible(v)) => {
                state.visible = v;
                if v {
                    state.dirty = true;
                }
            }
            Some(Event::Viewport(vp)) => {
                let new_zoom = if vp.zoom.is_finite() && vp.zoom > 0.0 {
                    vp.zoom
                } else {
                    1.0
                };
                let new_sx = if vp.scroll_x.is_finite() {
                    vp.scroll_x
                } else {
                    0.0
                };
                let new_sy = if vp.scroll_y.is_finite() {
                    vp.scroll_y
                } else {
                    0.0
                };
                let saved_anchor = state.last_anchor;
                let first_vp = !state.has_viewport;
                let zoom_changed = (new_zoom - state.zoom).abs() > 1e-4;
                let scroll_changed =
                    (new_sx - state.scroll_x).abs() > 0.5 || (new_sy - state.scroll_y).abs() > 0.5;
                state.has_viewport = true;
                state.zoom = new_zoom;
                state.scroll_x = new_sx;
                state.scroll_y = new_sy;
                if zoom_changed {
                    state.update_layout();
                    if state.pending_goto.is_none()
                        && let Some(anchor) = saved_anchor
                    {
                        state.request_scroll_to_anchor(anchor);
                    }
                }
                if first_vp && state.pending_goto.is_some() {
                    state.try_apply_pending_goto();
                } else if zoom_changed || scroll_changed || first_vp {
                    state.report_page_if_changed();
                }
                if zoom_changed || scroll_changed || first_vp {
                    state.dirty = true;
                }
            }
            Some(Event::Click { u, v, .. }) => {
                if let Some(ref layout) = state.layout
                    && let Some(hit) = layout.hit_test(
                        u,
                        v,
                        state.scroll_x,
                        state.scroll_y,
                        state.size.width,
                        state.size.height,
                    )
                {
                    state.worker.click(state.doc_gen, hit);
                }
            }
            Some(Event::Key(key)) => {
                if let Some(action) = key_action(&key, state.size) {
                    match action {
                        KeyAction::View(msg) => {
                            let _ = send_msg(&mut state.client, &msg);
                        }
                        KeyAction::SearchStep { dir } => state.worker.search_step(dir),
                    }
                }
            }
            Some(Event::Message(raw)) => match decode_inbound(&raw) {
                Ok(msg) => state.handle_inbound(msg),
                Err(err) => eprintln!("nvgui-pdf: geçersiz mesaj: {err}"),
            },
            Some(Event::Closed) => return Ok(()),
            None => {}
        }
    }
}

fn main() -> ExitCode {
    if env::args_os().nth(1).is_some_and(|arg| arg == "--check") {
        return match Library::load() {
            Ok(_) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("PDFium yüklenemedi: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let args = match parse_args(env::args().skip(1)) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("nvgui-pdf: {msg}");
            return ExitCode::FAILURE;
        }
    };
    let result = match args.ppm.as_deref() {
        Some(path) => run_ppm(&args, path),
        None => run_live(&args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("nvgui-pdf: {msg}");
            ExitCode::FAILURE
        }
    }
}
