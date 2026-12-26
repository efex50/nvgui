//! `nvgui-typst`: `nvgui` için canlı Typst önizleme canvas üreticisi.
//!
//! Kullanım:
//!   `nvgui-typst <ana-dosya.typ> [--root <dizin>]`
//!   `nvgui-typst <ana-dosya.typ> [--root <dizin>] --ppm <çıktı.ppm> --size WxH`

use nvgui_core::frame::{AlphaMode, PixelFormat};
use nvgui_core::geometry::{PixelRect, Size};
use nvgui_ipc::client::{CanvasClient, ClientError, Event};
use nvgui_ipc::shm::MAX_DIM;
use nvgui_typst::compiler::{
    ClickAction, CompiledDoc, CompilerHandle, compile_once, resolve_click, resolve_cursor,
};
use nvgui_typst::keys::view_action;
use nvgui_typst::protocol::{InboundMsg, OutboundMsg, decode_inbound, encode_outbound};
use nvgui_typst::render::{DocLayout, PageCache, write_ppm};
use nvgui_typst::world::PreviewWorld;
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
    main_file: PathBuf,
    root: Option<PathBuf>,
    ppm: Option<PathBuf>,
    size: Size,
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
    let mut main_file: Option<PathBuf> = None;
    let mut root: Option<PathBuf> = None;
    let mut ppm: Option<PathBuf> = None;
    let mut size = DEFAULT_SIZE;

    let mut args = iter.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--root için dizin gerekli".to_owned())?;
                root = Some(PathBuf::from(val));
            }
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
            "--help" | "-h" => {
                return Err(
                    "kullanım: nvgui-typst <ana-dosya.typ> [--root <dizin>] [--ppm <çıktı> --size WxH]"
                        .into(),
                );
            }
            other if other.starts_with('-') => {
                return Err(format!("bilinmeyen seçenek: {other}"));
            }
            path => {
                if main_file.is_some() {
                    return Err(format!("fazla dosya argümanı: {path}"));
                }
                main_file = Some(PathBuf::from(path));
            }
        }
    }

    let main_file = main_file.ok_or_else(|| {
        "kullanım: nvgui-typst <ana-dosya.typ> [--root <dizin>] [--ppm <çıktı> --size WxH]"
            .to_owned()
    })?;

    Ok(Args {
        main_file,
        root,
        ppm,
        size,
    })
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

fn run_ppm(args: &Args, out_path: &Path) -> Result<(), String> {
    let mut world =
        PreviewWorld::new(&args.main_file, args.root.as_deref()).map_err(|e| e.to_string())?;
    let compiled = compile_once(&mut world, 1);
    let Some(doc) = compiled.compiled else {
        let msgs: Vec<String> = compiled
            .diagnostics
            .iter()
            .map(|d| format!("{}:{}:{}: {}", d.path, d.line + 1, d.col + 1, d.message))
            .collect();
        return Err(format!("derleme hatası:\n{}", msgs.join("\n")));
    };

    let layout = DocLayout::compute(&doc.document, args.size.width, 1.0);
    let stride = args.size.width * 4;
    let mut buf = vec![0u8; stride as usize * args.size.height as usize];
    let mut cache = PageCache::default();
    cache.render_viewport(
        &doc.document,
        &doc.page_hashes,
        &layout,
        0.0,
        0.0,
        args.size.width,
        args.size.height,
        &mut buf,
        stride,
    );
    write_ppm(out_path, &buf, args.size.width, args.size.height)
        .map_err(|e| format!("PPM yazılamadı ({}): {e}", out_path.display()))
}

fn run_live(args: &Args) -> Result<(), String> {
    let world =
        PreviewWorld::new(&args.main_file, args.root.as_deref()).map_err(|e| e.to_string())?;
    let mut compiler = CompilerHandle::spawn(world);

    let mut client = CanvasClient::connect_from_env().map_err(|e| e.to_string())?;
    let mut size = DEFAULT_SIZE;
    let mut visible = true;
    let mut scroll_x = 0.0f32;
    let mut scroll_y = 0.0f32;
    let mut zoom = 1.0f32;

    client
        .configure(
            size.width,
            size.height,
            PixelFormat::Rgba8,
            AlphaMode::Opaque,
            SLOTS,
        )
        .map_err(|e| e.to_string())?;

    let mut cache = PageCache::default();
    let mut current: Option<CompiledDoc> = None;
    let mut layout: Option<DocLayout> = None;
    let mut last_content_size: Option<Size> = None;
    let mut dirty = false;

    loop {
        if let Some(output) = compiler.try_recv_latest() {
            let _ = send_msg(
                &mut client,
                &OutboundMsg::Diagnostics {
                    items: output.diagnostics,
                },
            );
            if let Some(compiled) = output.compiled {
                let _ = send_msg(
                    &mut client,
                    &OutboundMsg::Status {
                        pages: output.pages,
                        ms: output.ms,
                    },
                );
                let new_layout = DocLayout::compute(&compiled.document, size.width, zoom);
                if last_content_size != Some(new_layout.content_size) {
                    let _ = client.content_size(new_layout.content_size);
                    last_content_size = Some(new_layout.content_size);
                }
                layout = Some(new_layout);
                current = Some(compiled);
                dirty = true;
            }
        }

        if dirty
            && visible
            && let (Some(compiled), Some(doc_layout)) = (current.as_ref(), layout.as_ref())
        {
            match client.acquire(Some(Duration::from_millis(50))) {
                Ok(Some(mut frame)) => {
                    let stride = frame.stride();
                    cache.render_viewport(
                        &compiled.document,
                        &compiled.page_hashes,
                        doc_layout,
                        scroll_x,
                        scroll_y,
                        size.width,
                        size.height,
                        frame.pixels_mut(),
                        stride,
                    );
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

        let wait = if compiler.is_in_flight() || (dirty && visible) {
            Some(POLL_BUSY)
        } else {
            Some(POLL_IDLE)
        };

        let event = match client.poll_event(wait) {
            Ok(ev) => ev,
            Err(ClientError::Closed) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };

        match event {
            Some(Event::Resized { size: new_size, .. }) => {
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
                    if let Some(compiled) = current.as_ref() {
                        let new_layout = DocLayout::compute(&compiled.document, size.width, zoom);
                        if last_content_size != Some(new_layout.content_size) {
                            let _ = client.content_size(new_layout.content_size);
                            last_content_size = Some(new_layout.content_size);
                        }
                        layout = Some(new_layout);
                    }
                    dirty = true;
                }
            }
            Some(Event::Visible(v)) => {
                visible = v;
                if visible {
                    dirty = true;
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
                let zoom_changed = (new_zoom - zoom).abs() > 1e-4;
                let scroll_changed =
                    (new_sx - scroll_x).abs() > 0.5 || (new_sy - scroll_y).abs() > 0.5;
                zoom = new_zoom;
                scroll_x = new_sx;
                scroll_y = new_sy;
                if zoom_changed && let Some(compiled) = current.as_ref() {
                    let new_layout = DocLayout::compute(&compiled.document, size.width, zoom);
                    if last_content_size != Some(new_layout.content_size) {
                        let _ = client.content_size(new_layout.content_size);
                        last_content_size = Some(new_layout.content_size);
                    }
                    layout = Some(new_layout);
                }
                if zoom_changed || scroll_changed {
                    dirty = true;
                }
            }
            Some(Event::Click { u, v, .. }) => {
                if let (Some(compiled), Some(doc_layout)) = (current.as_ref(), layout.as_ref())
                    && let Some(pos) =
                        doc_layout.hit_test(u, v, scroll_x, scroll_y, size.width, size.height)
                    && let Some(action) = resolve_click(compiled, &pos)
                {
                    match action {
                        ClickAction::Source(target) => {
                            let _ = send_msg(
                                &mut client,
                                &OutboundMsg::Jump {
                                    path: target.path,
                                    line: target.line,
                                    col: target.col,
                                },
                            );
                        }
                        ClickAction::Internal(dest) => {
                            if let Some(y) = doc_layout.position_to_content_y(&dest) {
                                let max_y =
                                    doc_layout.content_size.height.saturating_sub(size.height)
                                        as f32;
                                let _ = send_msg(
                                    &mut client,
                                    &OutboundMsg::Scroll {
                                        y: y.clamp(0.0, max_y),
                                    },
                                );
                            }
                        }
                        ClickAction::ExternalIgnored => {}
                    }
                }
            }
            Some(Event::Key(key)) => {
                if let Some(msg) = view_action(&key, size) {
                    let _ = send_msg(&mut client, &msg);
                }
            }
            Some(Event::Message(raw)) => match decode_inbound(&raw) {
                Ok(InboundMsg::Source { path, text }) => {
                    let abs = PathBuf::from(path);
                    if let Err(err) = compiler.submit_source(abs, text) {
                        eprintln!("nvgui-typst: kaynak reddedildi: {err}");
                    }
                }
                Ok(InboundMsg::Cursor { path, byte }) => {
                    if let (Some(compiled), Some(doc_layout)) = (current.as_ref(), layout.as_ref())
                        && let Some(pos) = resolve_cursor(compiled, Path::new(&path), byte)
                        && let Some(target_y) = doc_layout.position_to_content_y(&pos)
                    {
                        let (vx, vy) =
                            doc_layout.clamp_scroll(scroll_x, scroll_y, size.width, size.height);
                        let _ = vx;
                        let view_top = vy as f32;
                        let view_bot = view_top + size.height as f32;
                        let margin = (size.height as f32 * 0.15).min(64.0);
                        if target_y < view_top + margin || target_y > view_bot - margin {
                            let max_y =
                                doc_layout.content_size.height.saturating_sub(size.height) as f32;
                            let desired_y =
                                (target_y - size.height as f32 * 0.35).clamp(0.0, max_y);
                            let _ = send_msg(&mut client, &OutboundMsg::Scroll { y: desired_y });
                        }
                    }
                }
                Err(err) => {
                    eprintln!("nvgui-typst: geçersiz mesaj: {err}");
                }
            },
            Some(Event::Closed) => return Ok(()),
            None => {}
        }
    }
}

fn main() -> ExitCode {
    let args = match parse_args(env::args().skip(1)) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("nvgui-typst: {msg}");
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
            eprintln!("nvgui-typst: {msg}");
            ExitCode::FAILURE
        }
    }
}
