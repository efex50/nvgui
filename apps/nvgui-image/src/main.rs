//! `nvgui-image`: `nvgui` için resim görüntüleyici canvas üreticisi.
//!
//! Kullanım:
//!   `nvgui-image [dosya]`
//!   `nvgui-image <dosya> --ppm <çıktı.ppm> --size WxH [--zoom z]`

use nvgui_core::frame::{AlphaMode, PixelFormat};
use nvgui_core::geometry::{PixelRect, Size};
use nvgui_image::cache::CACHE_MAX_BYTES;
use nvgui_image::decode::{
    DecodedAsset, LoadedImage, LoadedPayload, RepeatPolicy, StreamingAnim, load_image_from_path,
};
use nvgui_image::keys::{KeyAction, KeyTranslator};
use nvgui_image::protocol::{InboundMsg, OutboundMsg, ViewMode, decode_inbound, encode_outbound};
use nvgui_image::render::{Renderer, write_ppm};
use nvgui_image::view::{ViewMetrics, ViewState};
use nvgui_image::worker::DecodeWorker;
use nvgui_ipc::client::{CanvasClient, ClientError, Event};
use nvgui_ipc::shm::MAX_DIM;
use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEFAULT_SIZE: Size = Size {
    width: 800,
    height: 600,
};
const SLOTS: u32 = 2;
const POLL_DECODE: Duration = Duration::from_millis(8);
const INIT_RESIZE_WAIT: Duration = Duration::from_millis(100);

struct Args {
    file: Option<PathBuf>,
    ppm: Option<PathBuf>,
    size: Size,
    zoom: f32,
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

fn parse_args<I: IntoIterator<Item = String>>(iter: I) -> Result<Args, String> {
    let mut file: Option<PathBuf> = None;
    let mut ppm: Option<PathBuf> = None;
    let mut size = DEFAULT_SIZE;
    let mut zoom = 1.0f32;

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
            "--background" => {
                let val = args.next().unwrap_or_default();
                let rgb = val
                    .strip_prefix('#')
                    .filter(|v| v.len() == 6)
                    .and_then(|v| u32::from_str_radix(v, 16).ok())
                    .ok_or_else(|| "--background için #RRGGBB gerekli".to_owned())?;
                let [_, r, g, b] = rgb.to_be_bytes();
                nvgui_image::set_background([r, g, b]);
            }
            "--help" | "-h" => {
                return Err(
                    "kullanım: nvgui-image [dosya] [--ppm <çıktı> --size WxH [--zoom z]] [--background #RRGGBB]".into(),
                );
            }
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
    if let Ok(bytes) = encode_outbound(msg) {
        client.send_message(&bytes)?;
    }
    Ok(())
}

fn send_view(client: &mut CanvasClient, metrics: ViewMetrics) -> Result<(), ClientError> {
    send_msg(
        client,
        &OutboundMsg::View {
            zoom: metrics.zoom,
            fit: metrics.fit,
            scale: metrics.scale,
        },
    )
}

enum ActiveMedia {
    Cached {
        asset: Arc<DecodedAsset>,
        anim_index: usize,
        completed_loops: u32,
        next_deadline: Option<Instant>,
    },
    Streaming {
        stream: Box<StreamingAnim>,
        next_deadline: Option<Instant>,
    },
}

impl ActiveMedia {
    fn from_loaded(loaded: LoadedImage, now: Instant) -> Self {
        match loaded.payload {
            LoadedPayload::Cached(asset) => {
                let next_deadline = match asset.as_ref() {
                    DecodedAsset::Animated(anim) if anim.frames.len() > 1 => {
                        Some(now + anim.frames[0].delay)
                    }
                    _ => None,
                };
                Self::Cached {
                    asset,
                    anim_index: 0,
                    completed_loops: 0,
                    next_deadline,
                }
            }
            LoadedPayload::Streaming(stream) => {
                let next_deadline = if stream.frame_count > 1 {
                    Some(now + stream.current.delay)
                } else {
                    None
                };
                Self::Streaming {
                    stream,
                    next_deadline,
                }
            }
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        match self {
            Self::Cached { next_deadline, .. } | Self::Streaming { next_deadline, .. } => {
                *next_deadline
            }
        }
    }

    fn resume_animation(&mut self, now: Instant) {
        match self {
            Self::Cached {
                asset,
                anim_index,
                next_deadline,
                ..
            } => {
                if let DecodedAsset::Animated(anim) = asset.as_ref()
                    && anim.frames.len() > 1
                    && next_deadline.is_some()
                {
                    let delay = anim.frames[*anim_index].delay;
                    *next_deadline = Some(now + delay);
                }
            }
            Self::Streaming {
                stream,
                next_deadline,
            } => {
                if stream.frame_count > 1 && next_deadline.is_some() {
                    *next_deadline = Some(now + stream.current.delay);
                }
            }
        }
    }

    fn tick(&mut self, now: Instant) -> Result<bool, String> {
        match self {
            Self::Cached {
                asset,
                anim_index,
                completed_loops,
                next_deadline,
            } => {
                let Some(dl) = *next_deadline else {
                    return Ok(false);
                };
                if now < dl {
                    return Ok(false);
                }
                let DecodedAsset::Animated(anim) = asset.as_ref() else {
                    *next_deadline = None;
                    return Ok(false);
                };
                if anim.frames.len() <= 1 {
                    *next_deadline = None;
                    return Ok(false);
                }
                let next = *anim_index + 1;
                if next >= anim.frames.len() {
                    match anim.repeat {
                        RepeatPolicy::Infinite => {
                            *anim_index = 0;
                        }
                        RepeatPolicy::Finite(limit) => {
                            *completed_loops = completed_loops.saturating_add(1);
                            if *completed_loops >= limit {
                                *next_deadline = None;
                                return Ok(false);
                            }
                            *anim_index = 0;
                        }
                    }
                } else {
                    *anim_index = next;
                }
                *next_deadline = Some(now + anim.frames[*anim_index].delay);
                Ok(true)
            }
            Self::Streaming {
                stream,
                next_deadline,
            } => {
                let Some(dl) = *next_deadline else {
                    return Ok(false);
                };
                if now < dl {
                    return Ok(false);
                }
                match stream.advance() {
                    Ok(Some(frame)) => {
                        *next_deadline = Some(now + frame.delay);
                        Ok(true)
                    }
                    Ok(None) => {
                        *next_deadline = None;
                        Ok(false)
                    }
                    Err(err) => {
                        *next_deadline = None;
                        Err(err)
                    }
                }
            }
        }
    }

    fn render(&self, renderer: &mut Renderer, view: &ViewState, buf: &mut [u8], stride: u32) {
        let Some(rect) = view.image_rect() else {
            renderer.render_blank(buf, view.win_size(), stride);
            return;
        };
        let win = view.win_size();
        match self {
            Self::Cached {
                asset, anim_index, ..
            } => match asset.as_ref() {
                DecodedAsset::Static(img) => renderer.render_raster(img, rect, win, buf, stride),
                DecodedAsset::Animated(anim) => {
                    if let Some(frame) = anim.frames.get(*anim_index) {
                        renderer.render_raster(&frame.image, rect, win, buf, stride);
                    } else {
                        renderer.render_blank(buf, win, stride);
                    }
                }
                DecodedAsset::Svg(svg) => renderer.render_svg(svg, rect, win, buf, stride),
            },
            Self::Streaming { stream, .. } => {
                renderer.render_raster(&stream.current.image, rect, win, buf, stride);
            }
        }
    }
}

fn run_ppm(args: &Args, out_path: &Path) -> Result<(), String> {
    let Some(raw_file) = args.file.as_deref() else {
        return Err("--ppm için bir giriş dosyası gerekli".into());
    };
    let abs = absolutize(raw_file)?;
    let loaded = load_image_from_path(&abs)?;
    let mut view = ViewState::new(args.size);
    view.set_image(loaded.width, loaded.height);
    if (args.zoom - 1.0).abs() > 1e-5 {
        view.zoom_by(args.zoom);
    }

    let stride = args.size.width * 4;
    let mut buf = vec![0u8; stride as usize * args.size.height as usize];
    let mut renderer = Renderer::new();
    let media = ActiveMedia::from_loaded(loaded, Instant::now());
    media.render(&mut renderer, &view, &mut buf, stride);
    write_ppm(out_path, &buf, args.size.width, args.size.height)
        .map_err(|e| format!("PPM yazılamadı ({}): {e}", out_path.display()))
}

fn apply_key_action(action: KeyAction, view: &mut ViewState) -> (ViewMetrics, bool) {
    let old_cs = view.content_size();
    let metrics = match action {
        KeyAction::Pan { dx, dy } => view.pan_by(dx, dy),
        KeyAction::ScrollTop => view.scroll_top(),
        KeyAction::ScrollBottom => view.scroll_bottom(),
        KeyAction::ZoomBy { factor } => view.zoom_by(factor),
        KeyAction::Fit => view.set_fit(),
        KeyAction::Actual => view.set_actual(),
    };
    (metrics, metrics.content_size != old_cs)
}

fn run_live(args: &Args) -> Result<(), String> {
    let mut client = CanvasClient::connect_from_env().map_err(|e| e.to_string())?;
    let mut size = DEFAULT_SIZE;
    let mut visible = true;

    let init_deadline = Instant::now() + INIT_RESIZE_WAIT;
    let mut deferred_events = Vec::new();
    while Instant::now() < init_deadline {
        let rem = init_deadline.saturating_duration_since(Instant::now());
        match client.poll_event(Some(rem)) {
            Ok(Some(Event::Resized { size: s, .. })) => {
                size = clamp_size(s);
                break;
            }
            Ok(Some(Event::Visible(v))) => visible = v,
            Ok(Some(Event::Closed)) => return Ok(()),
            Ok(Some(other)) => deferred_events.push(other),
            Ok(None) => break,
            Err(ClientError::Closed) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        }
    }

    client
        .configure(
            size.width,
            size.height,
            PixelFormat::Rgba8,
            AlphaMode::Opaque,
            SLOTS,
        )
        .map_err(|e| e.to_string())?;

    let mut worker = DecodeWorker::spawn(CACHE_MAX_BYTES);
    let mut renderer = Renderer::new();
    let mut view = ViewState::new(size);
    let mut keys = KeyTranslator::new();
    let mut active: Option<ActiveMedia> = None;
    let mut active_source: Option<(u64, String)> = None;
    let mut last_content_size: Option<Size> = None;
    let mut dirty = true;

    let mut source = Vec::new();
    let mut source_id = None;
    let mut accepted_lua_id: Option<u64> = None;
    if let Some(initial) = args.file.as_deref() {
        let path = absolutize(initial).unwrap_or_else(|_| initial.to_path_buf());
        worker.submit(0, path);
    }

    let mut deferred_iter = deferred_events.into_iter();
    loop {
        // Sonucu almadan ÖNCE okunur: iş ikisinin arasında biterse kısa bekleyip yeniden bakarız.
        let decoding = worker.has_pending();
        if let Some(outcome) = worker.try_recv_latest() {
            if accepted_lua_id.is_some_and(|id| id != outcome.client_id) {
                continue;
            }
            match outcome.result {
                Ok(loaded) => {
                    let path = outcome.path.to_string_lossy().into_owned();
                    let loaded_msg = OutboundMsg::Loaded {
                        id: outcome.client_id,
                        path: path.clone(),
                        width: loaded.width,
                        height: loaded.height,
                        format: loaded.format.as_str().to_owned(),
                        frames: loaded.frames,
                        ms: loaded.ms,
                    };
                    let metrics = if outcome.live {
                        view.update_image(loaded.width, loaded.height)
                    } else {
                        view.set_image(loaded.width, loaded.height)
                    };
                    active = Some(ActiveMedia::from_loaded(loaded, Instant::now()));
                    active_source = Some((outcome.client_id, path));
                    if last_content_size != Some(metrics.content_size) {
                        let _ = client.content_size(metrics.content_size);
                        last_content_size = Some(metrics.content_size);
                    }
                    let _ = send_msg(&mut client, &loaded_msg);
                    let _ = send_view(&mut client, metrics);
                    dirty = true;
                }
                Err(message) => {
                    if !outcome.live {
                        active = None;
                        active_source = None;
                        let metrics = view.clear_image();
                        if last_content_size != Some(metrics.content_size) {
                            let _ = client.content_size(metrics.content_size);
                            last_content_size = Some(metrics.content_size);
                        }
                    }
                    let _ = send_msg(
                        &mut client,
                        &OutboundMsg::Error {
                            id: outcome.client_id,
                            path: outcome.path.to_string_lossy().into_owned(),
                            message,
                        },
                    );
                    dirty = true;
                }
            }
        }

        if visible && let Some(media) = active.as_mut() {
            match media.tick(Instant::now()) {
                Ok(true) => dirty = true,
                Ok(false) => {}
                Err(message) => {
                    // Hata tek kez bildirilir; `active` silinmez ki son kare ekranda kalsın.
                    if let Some((id, path)) = active_source.as_ref() {
                        let _ = send_msg(
                            &mut client,
                            &OutboundMsg::Error {
                                id: *id,
                                path: path.clone(),
                                message,
                            },
                        );
                    }
                }
            }
        }

        if dirty && visible {
            match client.acquire(Some(Duration::from_millis(50))) {
                Ok(Some(mut frame)) => {
                    let stride = frame.stride();
                    match active.as_ref() {
                        Some(media) => {
                            media.render(&mut renderer, &view, frame.pixels_mut(), stride)
                        }
                        None => renderer.render_blank(frame.pixels_mut(), size, stride),
                    }
                    let res = frame.present(vec![PixelRect {
                        x: 0,
                        y: 0,
                        width: size.width,
                        height: size.height,
                    }]);
                    match res {
                        Ok(()) => dirty = false,
                        Err(ClientError::Closed) => return Ok(()),
                        Err(e) => return Err(e.to_string()),
                    }
                }
                Ok(None) => {}
                Err(ClientError::Closed) => return Ok(()),
                Err(e) => return Err(e.to_string()),
            }
        }

        let event = if let Some(ev) = deferred_iter.next() {
            Some(ev)
        } else {
            let wait = if decoding || (dirty && visible) {
                Some(POLL_DECODE)
            } else if visible
                && let Some(deadline) = active.as_ref().and_then(ActiveMedia::next_deadline)
            {
                Some(deadline.saturating_duration_since(Instant::now()))
            } else {
                // Duran resimde veya gizli penceredeyken blocking bekleme (CPU %0).
                None
            };
            match client.poll_event(wait) {
                Ok(ev) => ev,
                Err(ClientError::Closed) => return Ok(()),
                Err(e) => return Err(e.to_string()),
            }
        };

        let Some(event) = event else {
            continue;
        };

        match event {
            Event::Resized { size: new_size, .. } => {
                let clamped = clamp_size(new_size);
                if clamped != size {
                    size = clamped;
                    if let Err(e) = client.configure(
                        size.width,
                        size.height,
                        PixelFormat::Rgba8,
                        AlphaMode::Opaque,
                        SLOTS,
                    ) {
                        return match e {
                            ClientError::Closed => Ok(()),
                            other => Err(other.to_string()),
                        };
                    }
                    let metrics = view.set_window_size(size);
                    if last_content_size != Some(metrics.content_size) {
                        let _ = client.content_size(metrics.content_size);
                        last_content_size = Some(metrics.content_size);
                    }
                    if active.is_some() {
                        let _ = send_view(&mut client, metrics);
                    }
                    dirty = true;
                }
            }
            Event::Visible(v) => {
                let became_visible = v && !visible;
                visible = v;
                if became_visible {
                    if let Some(media) = active.as_mut() {
                        media.resume_animation(Instant::now());
                    }
                    dirty = true;
                }
            }
            Event::Viewport(vp) => {
                let (changed, cs_changed) = view.apply_server_viewport(vp);
                if cs_changed {
                    let cs = view.content_size();
                    if last_content_size != Some(cs) {
                        let _ = client.content_size(cs);
                        last_content_size = Some(cs);
                    }
                }
                if changed {
                    if active.is_some() {
                        let _ = send_view(&mut client, view.metrics());
                    }
                    dirty = true;
                }
            }
            Event::Key(key) => {
                if let Some(action) = keys.translate(&key, size) {
                    let (metrics, cs_changed) = apply_key_action(action, &mut view);
                    if cs_changed && last_content_size != Some(metrics.content_size) {
                        let _ = client.content_size(metrics.content_size);
                        last_content_size = Some(metrics.content_size);
                    }
                    if active.is_some() {
                        let _ = send_view(&mut client, metrics);
                    }
                    dirty = true;
                }
            }
            Event::Message(raw) => match decode_inbound(&raw) {
                Ok(InboundMsg::Prefetch { id, paths }) => {
                    if accepted_lua_id == Some(id) {
                        worker.prefetch(paths.map(PathBuf::from));
                    }
                }
                Ok(InboundMsg::Source {
                    id,
                    path,
                    text,
                    offset,
                    last,
                }) => {
                    if offset == 0 && accepted_lua_id.is_none_or(|prev| id > prev) {
                        source.clear();
                        source_id = Some(id);
                        accepted_lua_id = Some(id);
                    }
                    if accepted_lua_id != Some(id) || source_id != Some(id) {
                        continue;
                    }
                    if offset != source.len() as u64
                        || offset.saturating_add(text.len() as u64) > nvgui_image::MAX_FILE_BYTES
                    {
                        source_id = None;
                        source = Vec::new();
                        send_msg(
                            &mut client,
                            &OutboundMsg::Error {
                                id,
                                path,
                                message: "SVG parça sırası veya boyutu geçersiz".into(),
                            },
                        )
                        .map_err(|e| e.to_string())?;
                        continue;
                    }
                    source.extend_from_slice(text.as_bytes());
                    if last {
                        source_id = None;
                        worker.submit_source(id, path.into(), Some(std::mem::take(&mut source)));
                    }
                }
                Ok(InboundMsg::Open { path, id }) => {
                    if accepted_lua_id.is_some_and(|prev| id <= prev) {
                        continue;
                    }
                    accepted_lua_id = Some(id);
                    worker.submit(id, PathBuf::from(path));
                }
                Ok(InboundMsg::View { mode }) => {
                    let old_cs = view.content_size();
                    let metrics = match mode {
                        ViewMode::Fit => view.set_fit(),
                        ViewMode::Actual => view.set_actual(),
                    };
                    if metrics.content_size != old_cs
                        && last_content_size != Some(metrics.content_size)
                    {
                        let _ = client.content_size(metrics.content_size);
                        last_content_size = Some(metrics.content_size);
                    }
                    if active.is_some() {
                        let _ = send_view(&mut client, metrics);
                    }
                    dirty = true;
                }
                Err(err) => {
                    eprintln!("nvgui-image: geçersiz mesaj: {err}");
                }
            },
            Event::Click { .. } => {}
            Event::Closed => return Ok(()),
        }
    }
}

fn write_png(path: &Path) -> Result<(), String> {
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    let image = load_image_from_path(path)?;
    let raster = match &image.payload {
        LoadedPayload::Streaming(anim) => &anim.current.image,
        LoadedPayload::Cached(asset) => match asset.as_ref() {
            DecodedAsset::Static(img) => img,
            DecodedAsset::Animated(anim) => &anim.frames.first().ok_or("boş animasyon")?.image,
            DecodedAsset::Svg(doc) => {
                use resvg::tiny_skia::{Pixmap, Transform};
                let mut pixels =
                    Pixmap::new(doc.int_width, doc.int_height).ok_or("SVG boyutu geçersiz")?;
                resvg::render(&doc.tree, Transform::identity(), &mut pixels.as_mut());
                return std::io::Write::write_all(
                    &mut std::io::stdout(),
                    &pixels.encode_png().map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string());
            }
        },
    };
    PngEncoder::new(std::io::stdout())
        .write_image(
            &raster.pixels,
            raster.width,
            raster.height,
            ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())
}
fn main() -> ExitCode {
    if env::args().nth(1).as_deref() == Some("--png")
        && let Some(path) = env::args_os().nth(2)
    {
        return match write_png(Path::new(&path)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("PNG oluşturulamadı: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let args = match parse_args(env::args().skip(1)) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("nvgui-image: {msg}");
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
            eprintln!("nvgui-image: {msg}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn streaming_gif_bytes() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"GIF89a");
        out.extend_from_slice(&1024u16.to_le_bytes());
        out.extend_from_slice(&1024u16.to_le_bytes());
        out.extend_from_slice(&[0x91, 0, 0]);
        out.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0]);
        // Sonsuz döngü uzantısı: son kare sonrası dosya yeniden açılsın.
        out.extend_from_slice(&[0x21, 0xFF, 11]);
        out.extend_from_slice(b"NETSCAPE2.0");
        out.extend_from_slice(&[3, 1, 0, 0, 0]);

        // 17 * 1024 * 1024 * 4 = 68 MiB > ANIM_CACHE_BUDGET_BYTES (64 MiB).
        let codes = [4u32, 0, 4, 0, 4, 0, 4, 0, 5];
        let mut bits = 0u32;
        for (i, c) in codes.iter().enumerate() {
            bits |= c << (i * 3);
        }
        for _ in 0..17 {
            out.extend_from_slice(&[0x21, 0xF9, 4, 0x04]);
            out.extend_from_slice(&10u16.to_le_bytes());
            out.extend_from_slice(&[0, 0]);
            out.push(0x2C);
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&2u16.to_le_bytes());
            out.extend_from_slice(&2u16.to_le_bytes());
            out.extend_from_slice(&[0, 2, 4]);
            out.extend_from_slice(&bits.to_le_bytes());
            out.push(0);
        }
        out.push(0x3B);
        out
    }

    #[test]
    fn streaming_anim_error_clears_deadline_and_keeps_last_frame() {
        let dir = std::env::temp_dir().join(format!("nvgui-image-err-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("anim.gif");
        let loaded = fs::write(&path, streaming_gif_bytes())
            .map_err(|e| e.to_string())
            .and_then(|()| load_image_from_path(&path));
        // Dosya silinir: açık FD mevcut kareleri bitirince döngü başında yeniden açma hata verir.
        let _ = fs::remove_dir_all(&dir);
        let loaded = loaded.unwrap();
        assert!(matches!(loaded.payload, LoadedPayload::Streaming(_)));

        let mut now = Instant::now();
        let size = Size {
            width: 1024,
            height: 1024,
        };
        let mut view = ViewState::new(size);
        view.set_image(loaded.width, loaded.height);
        let mut media = ActiveMedia::from_loaded(loaded, now);

        let mut errors = 0usize;
        for _ in 0..32 {
            let Some(deadline) = media.next_deadline() else {
                break;
            };
            now = deadline;
            match media.tick(now) {
                Ok(true) => {}
                Ok(false) => break,
                Err(_) => {
                    errors += 1;
                    break;
                }
            }
        }

        assert_eq!(errors, 1);
        assert_eq!(media.next_deadline(), None);
        assert_eq!(media.tick(now + Duration::from_secs(10)), Ok(false));
        media.resume_animation(now + Duration::from_secs(10));
        assert_eq!(media.next_deadline(), None);
        assert_eq!(media.tick(now + Duration::from_secs(20)), Ok(false));

        let mut renderer = Renderer::new();
        let stride = size.width * 4;
        let mut buf = vec![0u8; stride as usize * size.height as usize];
        media.render(&mut renderer, &view, &mut buf, stride);
        assert_eq!(&buf[..4], &[255, 0, 0, 255]);
    }
}
