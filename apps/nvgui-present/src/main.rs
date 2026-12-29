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
use nvgui_ipc::present::{OutputLease, PresentClient, ToPresenter, ToServer};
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

struct Pending {
    lease: OutputLease,
    damage: Vec<PixelRect>,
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
    buffers: Option<(PixelLayout, Vec<ShmRegion>)>,
    pending: Option<Pending>,
    /// Son kare; pencere yeniden boyutlanınca yenisi gelene kadar gösterilir.
    pixels: Vec<u8>,
    pixels_size: (u32, u32),
    link: Link,
    fullscreen: bool,
    outcome: Result<()>,
}

impl App {
    /// Yazma hatasında çıkılmaz: nedeni (devralındı, oturum bitti) okuyucu thread bildirir.
    fn send(&self, msg: &ToServer) {
        if let Err(err) = self.client.send(msg) {
            tracing::debug!(error = %err, "oturuma yazılamadı");
        }
    }

    fn flush_transfer(&self) {
        while let Some(wire) = self.tunnel.pop() {
            self.send(&ToServer::Data(wire));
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
        if let Some(text) = self.keymap.take() {
            self.send(&ToServer::Keymap(text));
        }
        self.send(&ToServer::LayoutGroup(self.input.group()));
        if self.window.as_ref().is_some_and(|w| w.has_focus()) {
            self.send(&ToServer::Input(PlatformEvent::Focus(true)));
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
                self.flush_transfer();
            }
            ToPresenter::Attached { connection, .. } => {
                tracing::info!(connection, "oturuma bağlanıldı");
            }
            ToPresenter::Buffers { layout, .. } => self.buffers = Some((layout, regions)),
            ToPresenter::Frame { lease, damage } => {
                self.pending = Some(Pending { lease, damage });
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

    /// Bekleyen kareyi oturumun belleğinden alır ve slotu geri verir.
    fn take_pending(&mut self, event_loop: &ActiveEventLoop) -> Option<Vec<PixelRect>> {
        let Pending { lease, damage } = self.pending.take()?;
        let (layout, regions) = self.buffers.as_ref()?;
        let region = regions.get(lease.slot as usize)?;
        self.pixels.resize(region.len(), 0);
        self.pixels_size = (layout.width, layout.height);
        if let Err(err) = region.copy_to(&mut self.pixels) {
            self.fail(event_loop, err.into());
            return None;
        }
        self.send(&ToServer::Release(lease));
        Some(damage)
    }

    fn draw(&mut self, event_loop: &ActiveEventLoop) {
        let damage = self.take_pending(event_loop);
        let got_frame = damage.is_some();
        if let Err(err) = self.blit(damage.as_deref()) {
            self.fail(event_loop, err);
            return;
        }
        if got_frame {
            self.send(&ToServer::FrameDone);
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
        let (sw, sh) = self.pixels_size;
        let cols = sw.min(size.width) as usize;
        let rows = sh.min(size.height) as usize;
        if (sw, sh) != (size.width, size.height) {
            buffer.fill(0);
        }
        for y in 0..rows {
            let src = &self.pixels[y * sw as usize * 4..][..cols * 4];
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
                self.flush_transfer();
            }
            UserEvent::Transfer => self.flush_transfer(),
            UserEvent::Server(msg, regions) => self.handle_server(event_loop, msg, regions),
            UserEvent::Lost(reason) => {
                self.fail(event_loop, anyhow!("oturum bağlantısı koptu: {reason}"));
            }
            UserEvent::Keymap(text) => {
                self.input.set_keymap(&text);
                if self.link == Link::Attached {
                    self.send(&ToServer::Keymap(text));
                } else {
                    self.keymap = Some(text);
                }
            }
            UserEvent::LayoutGroup(group) => {
                self.input.set_group(group);
                if self.link == Link::Attached {
                    self.send(&ToServer::LayoutGroup(self.input.group()));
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
                    self.send(&ToServer::Detach);
                    return event_loop.exit();
                }
                HostEvent::Platform(ev) => ToServer::Input(ev),
                HostEvent::LayoutGroup(group) => ToServer::LayoutGroup(group),
            };
            if self.link == Link::Attached {
                self.send(&msg);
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
        buffers: None,
        pending: None,
        pixels: Vec::new(),
        pixels_size: (0, 0),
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
}
