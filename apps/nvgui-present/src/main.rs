//! Kalıcı oturumun hazır karelerini Wayland penceresinde gösterir, girdiyi oturuma yollar.
//! GPU kullanmaz; uzakta waypipe altında da çalışır.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow};
use nvgui_core::clipboard::Data;
use nvgui_core::frame::PixelLayout;
use nvgui_core::geometry::PixelRect;
use nvgui_core::input::PlatformEvent;
use nvgui_host::{HostEvent, HostInput, apply_cursor, apply_fullscreen, keymap};
use nvgui_ipc::present::{OutputLease, PresentClient, ToPresenter, ToServer, is_write_timeout};
use nvgui_ipc::shm::ShmRegion;
use nvgui_ipc::transfer::Tunnel;
use softbuffer::Rect;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, OwnedDisplayHandle};
use winit::platform::wayland::WindowAttributesExtWayland;
use winit::window::{Fullscreen, Window, WindowId};

/// Masaüstü pencereyi ilk kareden sonra yerleştirir. Boyut oturmadan bağlanılırsa
/// uygulamalar geçici boyuta göre yeniden yerleşir ve ör. PDF kayar.
const MAP_SETTLE: Duration = Duration::from_millis(80);
const RESIZE_SETTLE: Duration = Duration::from_millis(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    /// Pencerenin ilk karesi bekleniyor.
    Unmapped,
    /// Boyut oturunca bağlanılacak.
    Settling(Instant),
    Attached,
}

enum UserEvent {
    /// Masaüstünün veri aygıtından.
    Data(Data),
    /// Aktarım iş parçacıklarında gönderilecek ileti var.
    Transfer,
    Server(ToPresenter, Vec<ShmRegion>),
    /// Bağlantı koptu; `Closed` gelmediyse hata metni.
    Lost(String),
    Keymap(String),
    LayoutGroup(u32),
}

const MAX_PENDING_DAMAGE: usize = 256;

struct Pending {
    lease: OutputLease,
    damage: Vec<PixelRect>,
}

struct TakenFrame {
    messages: Vec<ToServer>,
    damage: Option<Vec<PixelRect>>,
    had_pending: bool,
    error: Option<anyhow::Error>,
}

struct FrameState {
    buffers: Option<(PixelLayout, Vec<ShmRegion>)>,
    pending: Option<Pending>,
    /// Son kare; pencere yeniden boyutlanınca yenisi gelene kadar gösterilir.
    pixels: Vec<u8>,
    pixels_size: (u32, u32),
}

fn merge_damage(mut prev: Vec<PixelRect>, next: Vec<PixelRect>) -> Vec<PixelRect> {
    // Boş liste tüm yüzeyin yeniden çizilmesi demektir.
    if prev.is_empty() || next.is_empty() {
        return Vec::new();
    }
    prev.extend(next);
    if prev.len() > MAX_PENDING_DAMAGE {
        return Vec::new();
    }
    prev
}

impl FrameState {
    fn new() -> Self {
        Self {
            buffers: None,
            pending: None,
            pixels: Vec::new(),
            pixels_size: (0, 0),
        }
    }

    fn on_buffers(&mut self, layout: PixelLayout, regions: Vec<ShmRegion>) -> Vec<ToServer> {
        self.buffers = Some((layout, regions));
        // Yeni tampon kümesi eski bekleyen karenin slotunu geçersiz kılar.
        match self.pending.take() {
            Some(old) => vec![ToServer::Release(old.lease), ToServer::FrameDone],
            None => Vec::new(),
        }
    }

    fn on_frame(&mut self, lease: OutputLease, damage: Vec<PixelRect>) -> Option<ToServer> {
        let (release, damage) = match self.pending.take() {
            Some(prev) => (
                Some(ToServer::Release(prev.lease)),
                merge_damage(prev.damage, damage),
            ),
            None => (None, damage),
        };
        self.pending = Some(Pending { lease, damage });
        release
    }

    /// Bekleyen kareyi oturumun belleğinden alır; okunamasa da slotu ve çizim ritmini serbest bırakır.
    fn take_pending(&mut self) -> TakenFrame {
        let Some(Pending { lease, damage }) = self.pending.take() else {
            return TakenFrame {
                messages: Vec::new(),
                damage: None,
                had_pending: false,
                error: None,
            };
        };
        let Some((layout, regions)) = self.buffers.as_ref() else {
            tracing::warn!(slot = lease.slot, "tampon yokken kare geldi");
            return TakenFrame {
                messages: vec![ToServer::Release(lease)],
                damage: None,
                had_pending: true,
                error: None,
            };
        };
        let Some(region) = regions.get(lease.slot as usize) else {
            tracing::warn!(slot = lease.slot, "geçersiz kare tamponu");
            return TakenFrame {
                messages: vec![ToServer::Release(lease)],
                damage: None,
                had_pending: true,
                error: None,
            };
        };
        self.pixels.resize(region.len(), 0);
        self.pixels_size = (layout.width, layout.height);
        if let Err(err) = region.copy_to(&mut self.pixels) {
            return TakenFrame {
                messages: Vec::new(),
                damage: None,
                had_pending: true,
                error: Some(err.into()),
            };
        }
        TakenFrame {
            messages: vec![ToServer::Release(lease)],
            damage: Some(damage),
            had_pending: true,
            error: None,
        }
    }
}

/// Uzak sunucuda çalışan pencere (waypipe) masaüstü panosunu yalnızca izinle paylaşır.
/// Köprüyle açılan pencere bu bilgisayardadır; izin denetimi köprüdedir.
fn shares_clipboard(flag: bool, ssh: bool, display: &str) -> bool {
    flag || (!ssh && !display.contains("waypipe"))
}

struct App {
    device: Option<nvgui_host::data_device::Device>,
    share: bool,
    tunnel: Tunnel,
    proxy: winit::event_loop::EventLoopProxy<UserEvent>,
    client: PresentClient,
    context: softbuffer::Context<OwnedDisplayHandle>,
    window: Option<Arc<Window>>,
    surface: Option<softbuffer::Surface<OwnedDisplayHandle, Arc<Window>>>,
    input: HostInput,
    ime_allowed: bool,
    keymap: Option<String>,
    frames: FrameState,
    link: Link,
    fullscreen: bool,
    outcome: Result<()>,
}

impl App {
    /// Yazma hatasında (kopma) çıkılmaz: nedeni (devralındı, oturum bitti) okuyucu thread bildirir.
    /// Zaman aşımında sunucu okumuyor demektir ve çerçeve yarım kalmış olabilir.
    fn send(&mut self, event_loop: &ActiveEventLoop, msg: &ToServer) -> bool {
        if let Err(err) = self.client.send(msg) {
            if is_write_timeout(&err) {
                self.fail(event_loop, anyhow!("oturuma yazılamadı: {err}"));
                return false;
            }
            tracing::debug!(error = %err, "oturuma yazılamadı");
        }
        true
    }

    fn flush_transfer(&mut self, event_loop: &ActiveEventLoop) {
        while let Some(wire) = self.tunnel.pop() {
            if !self.send(event_loop, &ToServer::Data(wire)) {
                return;
            }
        }
    }

    fn attach(&mut self, event_loop: &ActiveEventLoop) {
        self.link = Link::Attached;
        if let Err(err) = self.client.attach(self.input.size(), self.input.scale()) {
            return self.fail(event_loop, err.into());
        }
        if let Some(window) = &self.window {
            let proxy = self.proxy.clone();
            self.device =
                nvgui_host::data_device::Device::start(window.clone(), self.share, move |data| {
                    let _ = proxy.send_event(UserEvent::Data(data));
                });
        }
        if let Some(text) = self.keymap.take()
            && !self.send(event_loop, &ToServer::Keymap(text))
        {
            return;
        }
        if !self.send(event_loop, &ToServer::LayoutGroup(self.input.group())) {
            return;
        }
        if self.window.as_ref().is_some_and(|w| w.has_focus()) {
            self.send(event_loop, &ToServer::Input(PlatformEvent::Focus(true)));
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, err: anyhow::Error) {
        self.outcome = Err(err);
        event_loop.exit();
    }

    fn handle_server(
        &mut self,
        event_loop: &ActiveEventLoop,
        msg: ToPresenter,
        regions: Vec<ShmRegion>,
    ) {
        match msg {
            ToPresenter::Data(wire) => {
                if let Some(data) = self.tunnel.receive(wire)
                    && let Some(device) = &self.device
                {
                    device.send(data);
                }
                self.flush_transfer(event_loop);
            }
            ToPresenter::Attached { connection, .. } => {
                tracing::info!(connection, "oturuma bağlanıldı");
            }
            ToPresenter::Buffers { layout, .. } => {
                for msg in self.frames.on_buffers(layout, regions) {
                    if !self.send(event_loop, &msg) {
                        return;
                    }
                }
            }
            ToPresenter::Frame { lease, damage } => {
                if let Some(release) = self.frames.on_frame(lease, damage)
                    && !self.send(event_loop, &release)
                {
                    return;
                }
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            ToPresenter::Title(title) => {
                if let Some(window) = &self.window {
                    window.set_title(&title);
                }
            }
            ToPresenter::Cursor(name) => {
                if let Some(window) = &self.window {
                    apply_cursor(window, name.as_deref());
                }
            }
            ToPresenter::ImeAllowed(allowed) => {
                if allowed != self.ime_allowed
                    && let Some(window) = &self.window
                {
                    window.set_ime_allowed(allowed);
                    self.ime_allowed = allowed;
                }
            }
            ToPresenter::Fullscreen(on) => {
                if let Some(window) = &self.window {
                    apply_fullscreen(window, on);
                }
            }
            ToPresenter::Refused { reason } => self.fail(event_loop, anyhow!(reason)),
            ToPresenter::Closed => event_loop.exit(),
        }
    }

    fn draw(&mut self, event_loop: &ActiveEventLoop) {
        let taken = self.frames.take_pending();
        for msg in taken.messages {
            if !self.send(event_loop, &msg) {
                return;
            }
        }
        if let Some(err) = taken.error {
            self.fail(event_loop, err);
            return;
        }
        if let Err(err) = self.blit(taken.damage.as_deref()) {
            self.fail(event_loop, err);
            return;
        }
        if taken.had_pending {
            self.send(event_loop, &ToServer::FrameDone);
        }
    }

    fn blit(&mut self, damage: Option<&[PixelRect]>) -> Result<()> {
        let size = self.input.size();
        let (Some(window), Some(surface), Some(w), Some(h)) = (
            &self.window,
            &mut self.surface,
            NonZeroU32::new(size.width),
            NonZeroU32::new(size.height),
        ) else {
            return Ok(());
        };
        let err = |e: softbuffer::SoftBufferError| anyhow!("pencereye çizilemedi: {e}");
        surface.resize(w, h).map_err(err)?;
        let mut buffer = surface.buffer_mut().map_err(err)?;
        let (sw, sh) = self.frames.pixels_size;
        let cols = sw.min(size.width) as usize;
        let rows = sh.min(size.height) as usize;
        if (sw, sh) != (size.width, size.height) {
            buffer.fill(0);
        }
        for y in 0..rows {
            let src = &self.frames.pixels[y * sw as usize * 4..][..cols * 4];
            let dst = &mut buffer[y * size.width as usize..][..cols];
            for (out, px) in dst.iter_mut().zip(src.chunks_exact(4)) {
                *out = u32::from_le_bytes([px[0], px[1], px[2], 0]);
            }
        }
        window.pre_present_notify();
        let same_size = (sw, sh) == (size.width, size.height);
        let rects: Vec<Rect> = damage
            .filter(|_| same_size)
            .unwrap_or_default()
            .iter()
            .filter_map(|r| {
                Some(Rect {
                    x: r.x,
                    y: r.y,
                    width: NonZeroU32::new(r.width)?,
                    height: NonZeroU32::new(r.height)?,
                })
            })
            .collect();
        if rects.is_empty() {
            buffer.present().map_err(err)
        } else {
            buffer.present_with_damage(&rects).map_err(err)
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            // Masaüstü, simgeyi `nvgui.desktop` ile bu ad üzerinden eşler.
            .with_name("nvgui", "nvgui")
            .with_title("nvgui")
            .with_inner_size(LogicalSize::new(1280.0, 720.0))
            .with_fullscreen(self.fullscreen.then_some(Fullscreen::Borderless(None)));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                let err = anyhow::Error::from(err).context("pencere oluşturulamadı");
                return self.fail(event_loop, err);
            }
        };
        match softbuffer::Surface::new(&self.context, Arc::clone(&window)) {
            Ok(surface) => self.surface = Some(surface),
            Err(err) => {
                return self.fail(event_loop, anyhow!("pencere yüzeyi oluşturulamadı: {err}"));
            }
        }
        self.input.read_geometry(&window);
        window.request_redraw();
        self.window = Some(window);
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, _cause: StartCause) {
        if let Link::Settling(at) = self.link
            && Instant::now() >= at
        {
            self.attach(event_loop);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(match self.link {
            Link::Settling(at) => ControlFlow::WaitUntil(at),
            _ => ControlFlow::Wait,
        });
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Data(data) => {
                self.tunnel.send(data);
                self.flush_transfer(event_loop);
            }
            UserEvent::Transfer => self.flush_transfer(event_loop),
            UserEvent::Server(msg, regions) => self.handle_server(event_loop, msg, regions),
            UserEvent::Lost(reason) => {
                self.fail(event_loop, anyhow!("oturum bağlantısı koptu: {reason}"));
            }
            UserEvent::Keymap(text) => {
                self.input.set_keymap(&text);
                if self.link == Link::Attached {
                    self.send(event_loop, &ToServer::Keymap(text));
                } else {
                    self.keymap = Some(text);
                }
            }
            UserEvent::LayoutGroup(group) => {
                self.input.set_group(group);
                if self.link == Link::Attached {
                    self.send(event_loop, &ToServer::LayoutGroup(self.input.group()));
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(window) = self.window.clone() else {
            return;
        };
        if matches!(event, WindowEvent::RedrawRequested) {
            self.draw(event_loop);
            if self.link == Link::Unmapped {
                self.link = Link::Settling(Instant::now() + MAP_SETTLE);
            }
            return;
        }
        for ev in self.input.translate(&event, &window) {
            let msg = match ev {
                // Pencereyi kapatmak yalnızca ayrılmaktır; oturum yaşar.
                HostEvent::Platform(PlatformEvent::CloseRequested) => {
                    if self.send(event_loop, &ToServer::Detach) {
                        event_loop.exit();
                    }
                    return;
                }
                HostEvent::Platform(ev) => ToServer::Input(ev),
                HostEvent::LayoutGroup(group) => ToServer::LayoutGroup(group),
            };
            if self.link == Link::Attached && !self.send(event_loop, &msg) {
                return;
            }
        }
        if let (Link::Settling(_), WindowEvent::Resized(_)) = (self.link, &event) {
            self.link = Link::Settling(Instant::now() + RESIZE_SETTLE);
        }
    }
}

fn run(socket: &Path, fullscreen: bool, share: bool) -> Result<()> {
    let client = PresentClient::connect(socket).context("oturuma bağlanılamadı")?;
    let reader = client.try_clone()?;
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .context("olay döngüsü başlatılamadı")?;

    let proxy = event_loop.create_proxy();
    std::thread::Builder::new()
        .name("nvgui-present-rx".into())
        .spawn(move || {
            loop {
                let (event, last) = match reader.recv() {
                    Ok((msg, regions)) => {
                        let last = matches!(msg, ToPresenter::Closed | ToPresenter::Refused { .. });
                        (UserEvent::Server(msg, regions), last)
                    }
                    Err(err) => (UserEvent::Lost(err.to_string()), true),
                };
                if proxy.send_event(event).is_err() || last {
                    return;
                }
            }
        })?;

    let km_proxy = event_loop.create_proxy();
    let initial = keymap::start_keymap_watcher(move |ev| {
        let _ = km_proxy.send_event(match ev {
            keymap::HostKeymapEvent::Keymap(text) => UserEvent::Keymap(text),
            keymap::HostKeymapEvent::Group(group) => UserEvent::LayoutGroup(group),
        });
    });
    let _watcher = initial.watcher;

    let context = softbuffer::Context::new(event_loop.owned_display_handle())
        .map_err(|e| anyhow!("ekran bağlantısı kurulamadı: {e}"))?;
    let mut app = App {
        device: None,
        share,
        tunnel: Tunnel::new(false, {
            let proxy = std::sync::Mutex::new(event_loop.create_proxy());
            Arc::new(move || {
                if let Ok(proxy) = proxy.lock() {
                    let _ = proxy.send_event(UserEvent::Transfer);
                }
            })
        }),
        proxy: event_loop.create_proxy(),
        client,
        context,
        window: None,
        surface: None,
        input: HostInput::new(initial.keymap.as_deref(), initial.group),
        ime_allowed: false,
        keymap: initial.keymap,
        frames: FrameState::new(),
        link: Link::Unmapped,
        fullscreen,
        outcome: Ok(()),
    };
    event_loop
        .run_app(&mut app)
        .context("olay döngüsü hatası")?;
    app.outcome
}

/// Güncellemeden önce açılmış oturum eski sürümle çalışmayı sürdürür. İletiyi sunucu yazar;
/// eski sunucularda da görünsün diye çözüm burada eklenir.
fn refused_help(reason: &str, socket: &Path) -> Option<String> {
    if !reason.starts_with("protokol sürümü uyuşmuyor") {
        return None;
    }
    let name = socket.parent()?.file_name()?.to_str()?;
    Some(format!(
        "Bu oturum başka bir nvgui sürümüyle açılmış ve hâlâ çalışıyor.\n\
         Oturumun olduğu makinede terminalde açın, :wqa ile kaydedip bitirin, sonra yeniden bağlanın:\n  \
         nvgui --session {name} --tty"
    ))
}

fn main() -> ExitCode {
    nvgui_host::init_tracing();
    let mut args = std::env::args_os().skip(1).peekable();
    let (mut fullscreen, mut clipboard) = (false, false);
    while let Some(arg) = args.peek().and_then(|s| s.to_str()) {
        match arg {
            "--fullscreen" => fullscreen = true,
            "--clipboard" => clipboard = true,
            _ => break,
        }
        args.next();
    }
    let (Some(socket), None) = (args.next().map(PathBuf::from), args.next()) else {
        eprintln!(
            "Kullanım: nvgui-present [--fullscreen] [--clipboard] <oturum soketi>  (genelde `nvgui --session <ad>` başlatır)"
        );
        return ExitCode::FAILURE;
    };
    let share = shares_clipboard(
        clipboard,
        std::env::var_os("SSH_CONNECTION").is_some(),
        &std::env::var("WAYLAND_DISPLAY").unwrap_or_default(),
    );
    match run(&socket, fullscreen, share) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("nvgui-present: {err:#}");
            if let Some(help) = refused_help(&err.to_string(), &socket) {
                eprintln!("{help}");
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_window_shares_clipboard_only_with_permission() {
        assert!(shares_clipboard(false, false, "wayland-0"));
        assert!(!shares_clipboard(false, true, "wayland-0"));
        assert!(!shares_clipboard(false, false, "wayland-waypipe-1"));
        assert!(shares_clipboard(true, true, "wayland-waypipe-1"));
    }

    #[test]
    fn version_mismatch_names_the_session() {
        let socket = Path::new("/x/sessions/is/present.sock");
        let help = refused_help("protokol sürümü uyuşmuyor: sunucu 1, pencere 2", socket);
        assert!(help.unwrap().contains("nvgui --session is --tty"));
        assert!(refused_help("oturum başka bir pencerede açıldı", socket).is_none());
    }

    fn test_layout(width: u32, height: u32) -> PixelLayout {
        use nvgui_core::frame::{AlphaMode, PixelFormat};
        PixelLayout {
            width,
            height,
            stride: width * 4,
            format: PixelFormat::Bgrx8,
            alpha: AlphaMode::Opaque,
        }
    }

    fn test_lease(slot: u32, seq: u64) -> OutputLease {
        OutputLease {
            connection: 1,
            slot,
            seq,
        }
    }

    fn test_rect(x: u32, y: u32, width: u32, height: u32) -> PixelRect {
        PixelRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn coalesced_frames_release_superseded_lease_and_merge_damage() {
        let mut r0 = ShmRegion::create_writable(c"nvgui-test", 16).unwrap();
        let mut r1 = ShmRegion::create_writable(c"nvgui-test", 16).unwrap();
        r0.as_mut_slice().unwrap().fill(1);
        r1.as_mut_slice().unwrap().fill(2);

        let mut frames = FrameState::new();
        assert!(
            frames
                .on_buffers(test_layout(2, 2), vec![r0, r1])
                .is_empty()
        );
        let l0 = test_lease(0, 1);
        let l1 = test_lease(1, 2);
        let d0 = test_rect(0, 0, 1, 1);
        let d1 = test_rect(1, 1, 1, 1);
        assert_eq!(frames.on_frame(l0, vec![d0]), None);
        assert_eq!(frames.on_frame(l1, vec![d1]), Some(ToServer::Release(l0)));

        let taken = frames.take_pending();
        assert!(taken.error.is_none());
        assert!(taken.had_pending);
        assert_eq!(taken.messages, vec![ToServer::Release(l1)]);
        assert_eq!(taken.damage, Some(vec![d0, d1]));
        assert_eq!(frames.pixels, vec![2; 16]);

        assert!(merge_damage(Vec::new(), vec![d0]).is_empty());
        assert!(merge_damage(vec![d0], Vec::new()).is_empty());
        let many = vec![d0; MAX_PENDING_DAMAGE];
        assert!(merge_damage(many, vec![d1]).is_empty());
    }

    #[test]
    fn new_buffers_release_stale_pending_frame_and_finish_it() {
        let r0 = ShmRegion::create_writable(c"nvgui-test", 16).unwrap();
        let r1 = ShmRegion::create_writable(c"nvgui-test", 64).unwrap();
        let mut frames = FrameState::new();
        assert!(frames.on_buffers(test_layout(2, 2), vec![r0]).is_empty());
        let l0 = test_lease(0, 1);
        assert_eq!(frames.on_frame(l0, vec![test_rect(0, 0, 2, 2)]), None);

        let msgs = frames.on_buffers(test_layout(4, 4), vec![r1]);
        assert_eq!(msgs, vec![ToServer::Release(l0), ToServer::FrameDone]);
        let taken = frames.take_pending();
        assert!(!taken.had_pending);
        assert!(taken.messages.is_empty());
        assert!(taken.damage.is_none());
    }

    #[test]
    fn unusable_pending_frame_still_releases_lease_and_completes() {
        let mut frames = FrameState::new();
        let l0 = test_lease(0, 1);
        assert_eq!(frames.on_frame(l0, vec![test_rect(0, 0, 1, 1)]), None);
        let taken = frames.take_pending();
        assert!(taken.error.is_none());
        assert!(taken.had_pending);
        assert_eq!(taken.messages, vec![ToServer::Release(l0)]);
        assert!(taken.damage.is_none());

        let r0 = ShmRegion::create_writable(c"nvgui-test", 16).unwrap();
        assert!(frames.on_buffers(test_layout(2, 2), vec![r0]).is_empty());
        let l_oob = test_lease(5, 2);
        assert_eq!(frames.on_frame(l_oob, vec![test_rect(0, 0, 1, 1)]), None);
        let taken = frames.take_pending();
        assert!(taken.error.is_none());
        assert!(taken.had_pending);
        assert_eq!(taken.messages, vec![ToServer::Release(l_oob)]);
        assert!(taken.damage.is_none());
    }
}
