//! `nvgui-typst`: `nvgui` için canlı Typst önizleme canvas üreticisi.
//!
//! Kullanım:
//!   `nvgui-typst <ana-dosya.typ> [--root <dizin>]`
//!   `nvgui-typst <ana-dosya.typ> [--root <dizin>] --ppm <çıktı.ppm> --size WxH`
//!   `nvgui-typst <belge.md> [--markdown] [--pdf <çıktı.pdf>] [--stdin]`
//!
//! `.md` uzantısı ya da `--markdown` kaynağı Markdown sayar; `--stdin` metni
//! diskten değil standart girdiden okur (kaydedilmemiş buffer).

use nvgui_core::frame::{AlphaMode, PixelFormat};
use nvgui_core::geometry::{PixelRect, Size};
use nvgui_ipc::client::{CanvasClient, ClientError, Event};
use nvgui_ipc::shm::MAX_DIM;
use nvgui_typst::compiler::{
    ClickAction, CompiledDoc, CompilerHandle, Frontend, compile_once, resolve_click, resolve_cursor,
};
use nvgui_typst::keys::view_action;
use nvgui_typst::markdown::frontend::{MarkdownFrontend, MdView};
use nvgui_typst::protocol::{InboundMsg, OutboundMsg, decode_inbound, encode_outbound};
use nvgui_typst::render::{BG_COLOR, DocLayout, PAPER_COLOR, PageCache, write_ppm};
use nvgui_typst::world::PreviewWorld;
use std::env;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;
use typst::introspection::PagedPosition;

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
    pdf: Option<PathBuf>,
    markdown: bool,
    stdin: bool,
    /// Markdown'ı A4 sayfalara böl; PDF'te hep böyledir.
    paged: bool,
}

const USAGE: &str = "kullanım: nvgui-typst <belge.typ|belge.md> [--root <dizin>] [--markdown] [--paged] [--stdin] [--pdf <çıktı>] [--ppm <çıktı> --size WxH]";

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
    let mut pdf = None;
    let mut markdown = false;
    let mut stdin = false;
    let mut paged = false;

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
            "--pdf" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--pdf için çıktı yolu gerekli".to_owned())?;
                pdf = Some(PathBuf::from(val));
            }
            "--markdown" => markdown = true,
            "--stdin" => stdin = true,
            "--paged" => paged = true,
            "--" => {
                if let Some(path) = args.next() {
                    main_file = Some(PathBuf::from(path));
                }
            }
            "--size" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--size için WxH gerekli".to_owned())?;
                size = parse_size(&val)?;
            }
            "--help" | "-h" => return Err(USAGE.into()),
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

    let main_file = main_file.ok_or_else(|| USAGE.to_owned())?;
    markdown |= main_file
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"));

    Ok(Args {
        main_file,
        root,
        ppm,
        size,
        pdf,
        markdown,
        stdin,
        paged,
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

fn source_text(args: &Args) -> Result<String, String> {
    let mut bytes = Vec::new();
    if args.stdin {
        std::io::stdin()
            .read_to_end(&mut bytes)
            .map_err(|e| format!("girdi okunamadı: {e}"))?;
    } else {
        match std::fs::read(&args.main_file) {
            Ok(b) => bytes = b,
            // Henüz kaydedilmemiş belge: içerik ilk mesajla gelir.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", args.main_file.display())),
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn compile_batch(args: &Args) -> Result<CompiledDoc, String> {
    let mut world =
        PreviewWorld::new(&args.main_file, args.root.as_deref()).map_err(|e| e.to_string())?;
    let compiled = if args.markdown {
        let text = source_text(args)?;
        let mut frontend =
            MarkdownFrontend::new(&world, text, None).with_pages(args.paged || args.pdf.is_some());
        let out = frontend.compile(&mut world, Default::default(), 1);
        for w in &out.warnings {
            eprintln!("nvgui-typst: {}. satır: {}", w.line + 1, w.message);
        }
        out
    } else {
        if args.stdin {
            let text = source_text(args)?;
            let main = world.main_path().to_path_buf();
            world.set_overlay(&main, text).map_err(|e| e.to_string())?;
        }
        compile_once(&mut world, 1)
    };
    compiled.compiled.ok_or_else(|| {
        let msgs: Vec<String> = compiled
            .diagnostics
            .iter()
            .map(|d| format!("{}:{}:{}: {}", d.path, d.line + 1, d.col + 1, d.message))
            .collect();
        format!("derleme hatası:\n{}", msgs.join("\n"))
    })
}

/// Yarım dosya bırakmamak için geçici dosyaya yazıp yerine taşır.
fn run_pdf(args: &Args, out_path: &Path) -> Result<(), String> {
    let doc = compile_batch(args)?;
    let bytes = typst_pdf::pdf(&doc.document, &typst_pdf::PdfOptions::default()).map_err(|e| {
        format!(
            "PDF üretilemedi: {}",
            e.iter()
                .map(|d| d.message.to_string())
                .collect::<Vec<_>>()
                .join("; ")
        )
    })?;
    let mut name = std::ffi::OsString::from(".");
    name.push(out_path.file_name().ok_or("geçersiz PDF yolu")?);
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = out_path.with_file_name(name);
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, out_path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("PDF yazılamadı ({}): {e}", out_path.display())
        })
}

fn page_cache(args: &Args) -> PageCache {
    let continuous = args.markdown && !args.paged;
    PageCache::default().with_background(if continuous { PAPER_COLOR } else { BG_COLOR })
}

fn run_ppm(args: &Args, out_path: &Path) -> Result<(), String> {
    let doc = compile_batch(args)?;

    let layout = DocLayout::compute(&doc.document, args.size.width, 1.0);
    let stride = args.size.width * 4;
    let mut buf = vec![0u8; stride as usize * args.size.height as usize];
    let mut cache = page_cache(args);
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

/// Ekranda görünen ilk ve son Markdown satırı.
fn visible_lines(md: &MdView, layout: &DocLayout, top: u32, height: u32) -> Option<(usize, usize)> {
    let (top, bottom) = (top as f32, top as f32 + height as f32);
    let mut range: Option<(usize, usize)> = None;
    for a in &md.anchors {
        let position = PagedPosition {
            page: std::num::NonZeroUsize::new(a.page + 1)?,
            point: a.point,
        };
        let y = layout.position_to_content_y(&position)?;
        if y >= top - 1.0 && y < bottom {
            let line = md.line_col(a.md).0;
            range = Some(range.map_or((line, line), |(f, l)| (f.min(line), l.max(line))));
        }
    }
    range
}

fn run_live(args: &Args) -> Result<(), String> {
    let world =
        PreviewWorld::new(&args.main_file, args.root.as_deref()).map_err(|e| e.to_string())?;
    let main_path = world.main_path().to_path_buf();
    let mut compiler = if args.markdown {
        let text = source_text(args)?;
        let paged = args.paged;
        CompilerHandle::spawn_with(world, move |world, waker| {
            Box::new(MarkdownFrontend::new(world, text, Some(waker)).with_pages(paged))
        })
    } else {
        CompilerHandle::spawn(world)
    };
    // Markdown düzenleyiciye görünen satırları bildirir.
    let mut last_view = None;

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

    let mut cache = page_cache(args);
    let mut current: Option<CompiledDoc> = None;
    let mut layout: Option<DocLayout> = None;
    let mut last_content_size: Option<Size> = None;
    let mut dirty = false;
    let mut view_dirty = true;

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
                view_dirty = true;
            }
        }

        if view_dirty
            && let (Some(compiled), Some(doc_layout)) = (current.as_ref(), layout.as_ref())
            && let Some(md) = &compiled.markdown
            && visible
        {
            let (_, top) = doc_layout.clamp_scroll(scroll_x, scroll_y, size.width, size.height);
            if let Some((first, last)) = visible_lines(md, doc_layout, top, size.height)
                && last_view != Some((first, last))
            {
                last_view = Some((first, last));
                let _ = send_msg(&mut client, &OutboundMsg::View { first, last });
            }
            view_dirty = false;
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
                    view_dirty = true;
                }
            }
            Some(Event::Visible(v)) => {
                visible = v;
                if visible {
                    dirty = true;
                    view_dirty = true;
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
                    view_dirty = true;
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
                    let mut abs = PathBuf::from(path);
                    // Kaynak yolu sembolik bağlantı içerebilir.
                    if args.markdown {
                        abs.clone_from(&main_path);
                    }
                    if let Err(err) = compiler.submit_source(abs, text) {
                        eprintln!("nvgui-typst: kaynak reddedildi: {err}");
                    }
                }
                Ok(InboundMsg::Cursor { path, byte }) => {
                    let path = if args.markdown {
                        main_path.clone()
                    } else {
                        PathBuf::from(path)
                    };
                    if let (Some(compiled), Some(doc_layout)) = (current.as_ref(), layout.as_ref())
                        && let Some(pos) = resolve_cursor(compiled, &path, byte)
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
    let result = match (args.pdf.as_deref(), args.ppm.as_deref()) {
        (Some(path), _) => run_pdf(&args, path),
        (None, Some(path)) => run_ppm(&args, path),
        (None, None) => run_live(&args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("nvgui-typst: {msg}");
            ExitCode::FAILURE
        }
    }
}
