//! Kalıcı oturum sunucusu: `Session`'ı penceresiz çalıştırır, bağlı `nvgui-present`'e
//! bitmiş kareyi paylaşılan bellekle verir. Pencere yokken çizim yapılmaz.

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Instant;

use anyhow::{Context, Result};
use nvgui_core::frame::{AlphaMode, PixelFormat, PixelLayout};
use nvgui_core::geometry::{PixelRect, Size};
use nvgui_core::input::PlatformEvent;
use nvgui_ipc::present::{
    OutputLease, PRESENT_VERSION, PresentEvent, PresentServer, PresenterConn, ToPresenter, ToServer,
};
use nvgui_ipc::shm::ShmRegion;
use nvgui_ipc::transfer::Tunnel;
use nvgui_session::{
    Endpoint, Engine, Offscreen, Session, SessionConfig, SessionEvent, TextureFormat,
};

use crate::cli::SessionArgs;
use crate::launch::SessionPaths;

const DEFAULT_SIZE: Size = Size {
    width: 1280,
    height: 800,
};
const SLOTS: u32 = 2;

enum Event {
    Wake,
    Present(PresentEvent),
}

struct Slot {
    region: ShmRegion,
    /// Presenter'daki karenin numarası; `None` ise slot boş.
    lease_seq: Option<u64>,
}

/// Bağlı pencere.
struct Output {
    id: u64,
    conn: PresenterConn,
    size: Size,
    target: Option<Offscreen>,
    slots: Vec<Slot>,
    /// Son gönderilen kare; hasar bundan hesaplanır.
    last: Vec<u8>,
    next_seq: u64,
    awaiting_done: bool,
    /// Pano içeriği; bağlantıyla birlikte düşer.
    tunnel: Tunnel,
}

pub fn run(args: SessionArgs, paths: &SessionPaths) -> Result<ExitCode> {
    let _lock = paths.lock()?;
    let (tx, rx) = mpsc::channel();

    let wake_pending = Arc::new(AtomicBool::new(false));
    let waker = {
        let tx = tx.clone();
        let pending = Arc::clone(&wake_pending);
        Arc::new(move || {
            if !pending.swap(true, Ordering::AcqRel) {
                let _ = tx.send(Event::Wake);
            }
        })
    };

    let mut nvim_args = vec!["--embed".to_owned(), "--listen".to_owned()];
    nvim_args.push(path_arg(&paths.nvim)?);
    if args.clean {
        nvim_args.push("--clean".to_owned());
    }
    nvim_args.extend(args.files);
    // Çökmüş bir önceki oturumun soketi kalmış olabilir; kilit bizde.
    let _ = std::fs::remove_file(&paths.nvim);

    let data_wake: Arc<dyn Fn() + Send + Sync> = waker.clone();
    let mut cfg = SessionConfig::new(
        Endpoint::Embed {
            program: args.nvim_prog,
            args: nvim_args,
        },
        DEFAULT_SIZE,
        waker,
    );
    cfg.runtime_dir = Some(paths.dir.clone());
    cfg.lua_dir = args.lua_dir;
    cfg.font_family = args.font_family;
    cfg.font_size = args.font_size;
    nvgui_session::preload_fonts();
    let mut session = Session::new_headless(cfg, TextureFormat::Bgra8Unorm)?;
    session.set_output_visible(false);

    let server = PresentServer::bind(
        &paths.present,
        Arc::new(move |ev| {
            let _ = tx.send(Event::Present(ev));
        }),
    )
    .context("oturum soketi açılamadı")?;
    tracing::info!(dir = %paths.dir.display(), "oturum hazır");

    let mut pending: Option<(u64, PresenterConn)> = None;
    let mut output: Option<Output> = None;
    let mut dirty = true;
    while !session.should_exit() {
        let first = match session.next_deadline() {
            Some(deadline) => {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(ev) => Some(ev),
                    Err(RecvTimeoutError::Timeout) => {
                        dirty |= session.dispatch(SessionEvent::Timer);
                        None
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(ev) => Some(ev),
                Err(_) => break,
            },
        };
        for event in first.into_iter().chain(rx.try_iter()) {
            match event {
                Event::Wake => {
                    wake_pending.store(false, Ordering::Release);
                    dirty |= session.pump();
                }
                Event::Present(PresentEvent::Connected(id, conn)) => pending = Some((id, conn)),
                Event::Present(PresentEvent::Disconnected(id)) => {
                    if output.as_ref().is_some_and(|o| o.id == id) {
                        detach(&mut session, &mut output);
                    }
                }
                Event::Present(PresentEvent::Message(id, msg)) => {
                    dirty |= handle_message(
                        &mut session,
                        &mut output,
                        &mut pending,
                        &data_wake,
                        id,
                        msg,
                    );
                }
            }
        }
        if let Some(out) = &mut output
            && let Err(err) = out.sync(&mut session, &mut dirty)
        {
            tracing::warn!(error = %err, "pencereye kare gönderilemedi");
            detach(&mut session, &mut output);
        }
    }

    if let Some(out) = &output {
        let _ = out.conn.send(&ToPresenter::Closed, &[]);
    }
    drop(server);
    Ok(ExitCode::SUCCESS)
}

fn path_arg(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .context("oturum dizini geçerli UTF-8 olmalı")
}

/// Pencere gitti: basılı tuş ve düğmeler bırakılır, uygulamalar yaşar.
fn detach(session: &mut Session, output: &mut Option<Output>) {
    if output.take().is_some() {
        tracing::info!("pencere ayrıldı");
        session.dispatch(SessionEvent::Platform(PlatformEvent::Focus(false)));
        session.reset_presenter();
        session.set_output_visible(false);
    }
}

fn handle_message(
    session: &mut Session,
    output: &mut Option<Output>,
    pending: &mut Option<(u64, PresenterConn)>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    id: u64,
    msg: ToServer,
) -> bool {
    if let ToServer::Attach {
        version,
        size,
        scale,
    } = msg
    {
        let Some((_, conn)) = pending.take_if(|(pid, _)| *pid == id) else {
            return false;
        };
        if version != PRESENT_VERSION {
            let reason =
                format!("protokol sürümü uyuşmuyor: sunucu {PRESENT_VERSION}, pencere {version}");
            let _ = conn.send(&ToPresenter::Refused { reason }, &[]);
            return false;
        }
        // Son bağlanan kazanır: donmuş bir SSH bağlantısı oturumu kilitleyemez.
        if let Some(old) = output {
            let reason = "oturum başka bir pencerede açıldı".to_owned();
            let _ = old.conn.send(&ToPresenter::Refused { reason }, &[]);
        }
        detach(session, output);
        let attached = ToPresenter::Attached {
            version: PRESENT_VERSION,
            connection: id,
        };
        let title = ToPresenter::Title(session.title().to_owned());
        if conn
            .send(&attached, &[])
            .and_then(|()| conn.send(&title, &[]))
            .is_err()
        {
            return false;
        }
        tracing::info!(connection = id, ?size, scale, "pencere bağlandı");
        session.reset_presenter();
        session.set_output_visible(true);
        session.dispatch(SessionEvent::Platform(PlatformEvent::Resize {
            size,
            scale,
        }));
        *output = Some(Output {
            id,
            conn,
            size,
            target: None,
            slots: Vec::new(),
            last: Vec::new(),
            next_seq: 1,
            awaiting_done: false,
            tunnel: Tunnel::new(true, wake.clone()),
        });
        return true;
    }

    let Some(out) = output.as_mut().filter(|o| o.id == id) else {
        return false;
    };
    match msg {
        ToServer::Data(wire) => out
            .tunnel
            .receive(wire)
            .is_some_and(|data| session.desktop_data(data)),
        ToServer::Input(PlatformEvent::CloseRequested) | ToServer::Detach => {
            detach(session, output);
            false
        }
        ToServer::Input(event) => {
            if let PlatformEvent::Resize { size, .. } = event {
                out.size = size;
            }
            session.dispatch(SessionEvent::Platform(event))
        }
        ToServer::Keymap(text) => {
            session.set_keymap(text);
            false
        }
        ToServer::LayoutGroup(group) => {
            session.set_layout_group(group);
            false
        }
        ToServer::Release(lease) => {
            if let Some(slot) = out.slots.get_mut(lease.slot as usize)
                && slot.lease_seq == Some(lease.seq)
            {
                slot.lease_seq = None;
            }
            false
        }
        ToServer::FrameDone => {
            out.awaiting_done = false;
            session.dispatch(SessionEvent::Presented)
        }
        ToServer::Attach { .. } => false,
    }
}

impl Output {
    /// Pencere ayarlarını ve gerekiyorsa yeni kareyi gönderir.
    fn sync(&mut self, session: &mut Session, dirty: &mut bool) -> Result<()> {
        while let Some(data) = session.take_data() {
            self.tunnel.send(data);
        }
        while let Some(wire) = self.tunnel.pop() {
            self.conn.send(&ToPresenter::Data(wire), &[])?;
        }
        if let Some(title) = session.take_title_update() {
            self.conn.send(&ToPresenter::Title(title), &[])?;
        }
        if let Some(cursor) = session.take_cursor_update() {
            self.conn
                .send(&ToPresenter::Cursor(cursor.map(str::to_owned)), &[])?;
        }
        if let Some(ime) = session.take_ime_update() {
            self.conn.send(&ToPresenter::ImeAllowed(ime), &[])?;
        }
        if let Some(on) = session.take_fullscreen_request() {
            self.conn.send(&ToPresenter::Fullscreen(on), &[])?;
        }
        if !*dirty || self.awaiting_done || self.size.width == 0 || self.size.height == 0 {
            return Ok(());
        }
        if self.target.as_ref().map(Offscreen::size) != Some(self.size) {
            self.allocate(session)?;
        }
        let (Some(target), Some(index)) = (
            &self.target,
            self.slots.iter().position(|s| s.lease_seq.is_none()),
        ) else {
            return Ok(());
        };
        session.render_offscreen(target)?;
        let slot = &mut self.slots[index];
        let pixels = slot.region.as_mut_slice()?;
        session.read_offscreen_into(target, pixels)?;
        *dirty = false;

        let damage = changed_rows(&self.last, pixels, self.size);
        if damage.is_empty() {
            // Görüntü aynı; yine de uygulamaların çizim ritmi ilerlesin.
            session.dispatch(SessionEvent::Presented);
            return Ok(());
        }
        self.last.clear();
        self.last.extend_from_slice(pixels);
        let seq = self.next_seq;
        self.next_seq += 1;
        slot.lease_seq = Some(seq);
        self.awaiting_done = true;
        let lease = OutputLease {
            connection: self.id,
            slot: index as u32,
            seq,
        };
        self.conn.send(&ToPresenter::Frame { lease, damage }, &[])?;
        Ok(())
    }

    fn allocate(&mut self, session: &Session) -> Result<()> {
        let layout = PixelLayout {
            width: self.size.width,
            height: self.size.height,
            stride: self.size.width * 4,
            format: PixelFormat::Bgrx8,
            alpha: AlphaMode::Opaque,
        };
        let len = nvgui_ipc::shm::validate_layout(&layout)?;
        self.target = Some(session.create_offscreen(self.size)?);
        self.slots = (0..SLOTS)
            .map(|_| {
                Ok(Slot {
                    region: ShmRegion::create_writable(c"nvgui-output", len)?,
                    lease_seq: None,
                })
            })
            .collect::<Result<_>>()?;
        self.last.clear();
        let fds: Vec<_> = self.slots.iter().map(|s| s.region.as_fd()).collect();
        self.conn.send(
            &ToPresenter::Buffers {
                layout,
                slots: SLOTS,
            },
            &fds,
        )?;
        Ok(())
    }
}

/// Değişen satır bantları (tam genişlikte). Uzakta yalnızca bunlar taşınır.
fn changed_rows(old: &[u8], new: &[u8], size: Size) -> Vec<PixelRect> {
    /// Bu kadar aynı satır araya girmedikçe bantlar birleşir.
    const GAP: u32 = 16;
    let rect = |y: u32, end: u32| PixelRect {
        x: 0,
        y,
        width: size.width,
        height: end - y,
    };
    if old.len() != new.len() {
        return vec![rect(0, size.height)];
    }
    let row = size.width as usize * 4;
    let mut out: Vec<PixelRect> = Vec::new();
    for (y, (a, b)) in old.chunks_exact(row).zip(new.chunks_exact(row)).enumerate() {
        if a == b {
            continue;
        }
        let y = y as u32;
        match out.last_mut() {
            Some(last) if y - (last.y + last.height) < GAP => last.height = y + 1 - last.y,
            _ => out.push(rect(y, y + 1)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_rows_groups_nearby_rows() {
        let size = Size {
            width: 2,
            height: 100,
        };
        let old = vec![0u8; 800];
        assert_eq!(changed_rows(&[], &old, size).len(), 1);
        assert!(changed_rows(&old, &old, size).is_empty());
        let mut new = old.clone();
        for y in [3usize, 10, 60] {
            new[y * 8] = 1;
        }
        let got: Vec<_> = changed_rows(&old, &new, size)
            .iter()
            .map(|r| (r.y, r.height))
            .collect();
        assert_eq!(got, vec![(3, 8), (60, 1)]);
    }
}
