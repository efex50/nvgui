//! `nvgui`: yerel Wayland/winit penceresinde `Session`'ı çalıştıran giriş noktası.

mod audio;
mod bridge;
mod cli;
mod connect;
mod headless;
mod launch;
mod relay;

use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use nvgui_core::input::PlatformEvent;
use nvgui_host::{HostEvent, HostInput, apply_cursor, apply_fullscreen, keymap};
use nvgui_session::{Engine, NvimStartup, Session, SessionConfig, SessionEvent};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::platform::wayland::WindowAttributesExtWayland;
use winit::window::{Fullscreen, Window, WindowId};

use crate::cli::{CliArgs, ParseOutcome};

const DEFAULT_WIDTH: f64 = 1280.0;
const DEFAULT_HEIGHT: f64 = 720.0;
const DEFAULT_FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667);

#[derive(Debug, Clone)]
enum UserEvent {
    Data(nvgui_core::clipboard::Data),
    Wake,
    Keymap(String),
    LayoutGroup(u32),
    /// Host'un tuş tekrarı: `(rate, delay)`.
    Repeat(i32, i32),
}

/// Neovim'in ilk ekranı bu kadar beklenir, sonra pencere boş açılır. Boş kare önce çizilirse
/// içerik onun ekranda gösterilmesini, yani iki ekran yenilemesi, bekler.
const FIRST_CONTENT_WAIT: Duration = Duration::from_millis(120);

struct App {
    started: Instant,
    args: Option<(CliArgs, NvimStartup)>,
    keymap: Option<String>,
    /// Session kurulmadan gelen tekrar ayarı.
    repeat: Option<(i32, i32)>,
    proxy: EventLoopProxy<UserEvent>,
    device: Option<nvgui_host::data_device::Device>,
    window: Option<Arc<Window>>,
    session: Option<Session>,
    input: HostInput,
    dirty: bool,
    occluded: bool,
    init_error: Option<anyhow::Error>,
}

impl App {
    fn new(
        args: CliArgs,
        startup: NvimStartup,
        keymap: Option<String>,
        layout_group: u32,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Self {
        let input = HostInput::new(keymap.as_deref(), layout_group);
        Self {
            started: Instant::now(),
            args: Some((args, startup)),
            keymap,
            repeat: None,
            proxy,
            device: None,
            window: None,
            session: None,
            input,
            dirty: false,
            occluded: false,
            init_error: None,
        }
    }

    fn update_frame_interval(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        let Some(session) = &mut self.session else {
            return;
        };
        let interval = window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .filter(|&mhz| mhz > 0)
            .map(|mhz| Duration::from_nanos(1_000_000_000_000 / u64::from(mhz)))
            .unwrap_or(DEFAULT_FRAME_INTERVAL);
        session.set_frame_interval(interval);
    }

    fn sync_window(&mut self) {
        let (Some(window), Some(session)) = (&self.window, &mut self.session) else {
            return;
        };
        while let Some(d) = session.take_data() {
            if let Some(dev) = &self.device {
                dev.send(d)
            }
        }
        if let Some(title) = session.take_title_update() {
            window.set_title(&title);
        }
        if let Some(cursor) = session.take_cursor_update() {
            apply_cursor(window, cursor);
        }
        if let Some(on) = session.take_fullscreen_request() {
            apply_fullscreen(window, on);
        }
        if let Some(ime) = session.take_ime_update() {
            window.set_ime_allowed(ime);
        }
    }

    /// İçerik gelmeden çizilebilecek an; beklenen bir şey yoksa `None`.
    fn waiting_until(&self) -> Option<Instant> {
        let waiting = self.session.as_ref().is_some_and(|s| !s.has_content());
        let deadline = self.started + FIRST_CONTENT_WAIT;
        (waiting && Instant::now() < deadline).then_some(deadline)
    }

    fn can_draw(&self) -> bool {
        self.waiting_until().is_none()
            && !self.occluded
            && self.input.size().width > 0
            && self.input.size().height > 0
    }

    fn request_redraw_if_needed(&self) {
        if self.dirty
            && self.can_draw()
            && let Some(window) = &self.window
        {
            window.request_redraw();
        }
    }

    fn dispatch_platform(&mut self, event: PlatformEvent) {
        if let Some(session) = &mut self.session
            && session.dispatch(SessionEvent::Platform(event))
        {
            self.dirty = true;
        }
    }

    fn check_exit(&mut self, event_loop: &ActiveEventLoop) -> bool {
        if let Some(session) = &self.session
            && session.should_exit()
        {
            event_loop.exit();
            return true;
        }
        false
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let Some((args, startup)) = self.args.take() else {
            return;
        };

        let attrs = Window::default_attributes()
            // Masaüstü, simgeyi `nvgui.desktop` ile bu ad üzerinden eşler.
            .with_name("nvgui", "nvgui")
            .with_title("nvgui")
            .with_inner_size(LogicalSize::new(DEFAULT_WIDTH, DEFAULT_HEIGHT))
            .with_fullscreen(args.fullscreen.then_some(Fullscreen::Borderless(None)));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                self.init_error = Some(anyhow::Error::from(err).context("pencere oluşturulamadı"));
                event_loop.exit();
                return;
            }
        };

        self.input.read_geometry(&window);
        let size = self.input.size();
        let scale = self.input.scale();
        let waker = waker(&self.proxy);

        let frame_interval = window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .filter(|&mhz| mhz > 0)
            .map(|mhz| Duration::from_nanos(1_000_000_000_000 / u64::from(mhz)))
            .unwrap_or(DEFAULT_FRAME_INTERVAL);

        let mut cfg = SessionConfig::new(args.endpoint, size, waker);
        cfg.lua_dir = args.lua_dir;
        cfg.ui_only = args.ui_only;
        cfg.share_clipboard = args.ui_only && args.clipboard;
        cfg.output_scale = scale;
        cfg.font_family = args.font_family;
        cfg.font_size = args.font_size;
        cfg.keymap = self.keymap.take();
        cfg.frame_interval = frame_interval;

        let mut session = match Session::new_window(cfg, startup, Arc::clone(&window)) {
            Ok(s) => s,
            Err(err) => {
                self.init_error = Some(err);
                event_loop.exit();
                return;
            }
        };
        if self.input.group() != 0 {
            session.set_layout_group(self.input.group());
        }
        if let Some((rate, delay)) = self.repeat {
            session.set_repeat_info(rate, delay);
        }

        session.pump();
        self.dirty = true;
        let proxy = self.proxy.clone();
        self.device = nvgui_host::data_device::Device::start(
            window.clone(),
            !args.ui_only || args.clipboard,
            move |data| {
                let _ = proxy.send_event(UserEvent::Data(data));
            },
        );
        self.window = Some(window);
        self.session = Some(session);
        self.sync_window();
        self.request_redraw_if_needed();
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. })
            && let Some(session) = &mut self.session
        {
            if session.dispatch(SessionEvent::Timer) {
                self.dirty = true;
            }
            if self.check_exit(event_loop) {
                return;
            }
            self.sync_window();
            self.request_redraw_if_needed();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Data(d) => {
                if let Some(session) = &mut self.session {
                    self.dirty |= session.desktop_data(d);
                }
                self.sync_window();
                self.request_redraw_if_needed();
            }
            UserEvent::Wake => {
                if let Some(session) = &mut self.session
                    && session.pump()
                {
                    self.dirty = true;
                }
                if self.check_exit(event_loop) {
                    return;
                }
                self.sync_window();
                self.request_redraw_if_needed();
            }
            UserEvent::Repeat(rate, delay) => {
                self.repeat = Some((rate, delay));
                if let Some(session) = &mut self.session {
                    session.set_repeat_info(rate, delay);
                }
            }
            UserEvent::Keymap(km) => {
                self.input.set_keymap(&km);
                if let Some(session) = &mut self.session {
                    tracing::info!("host XKB keymap güncellendi");
                    session.set_keymap(km);
                } else {
                    self.keymap = Some(km);
                }
            }
            UserEvent::LayoutGroup(group) => {
                self.input.set_group(group);
                if let Some(session) = &mut self.session {
                    tracing::info!(
                        group = self.input.group(),
                        "host klavye düzen grubu güncellendi"
                    );
                    session.set_layout_group(self.input.group());
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if let Some(window) = self.window.clone() {
            for ev in self.input.translate(&event, &window) {
                match ev {
                    HostEvent::Platform(ev) => self.dispatch_platform(ev),
                    HostEvent::LayoutGroup(group) => {
                        if let Some(session) = &mut self.session {
                            session.set_layout_group(group);
                        }
                    }
                }
            }
        }
        match event {
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                self.request_redraw_if_needed();
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.update_frame_interval();
                self.request_redraw_if_needed();
            }
            WindowEvent::RedrawRequested => {
                if let Some(session) = &mut self.session
                    && session.pump()
                {
                    self.dirty = true;
                }
                if self.check_exit(event_loop) {
                    return;
                }
                self.sync_window();
                if !self.dirty || !self.can_draw() {
                    return;
                }
                if let Some(window) = &self.window {
                    window.pre_present_notify();
                }
                let result = self
                    .session
                    .as_mut()
                    .map(Session::render_window)
                    .unwrap_or(Ok(false));
                match result {
                    Ok(true) => {
                        self.dirty = false;
                        if let Some(session) = &mut self.session {
                            session.dispatch(SessionEvent::Presented);
                        }
                    }
                    Ok(false) => {
                        // Outdated/Timeout/Occluded: bir sonraki resize/olayda tekrar denenecek.
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "kare çizimi başarısız");
                        if matches!(err, nvgui_session::GpuError::DeviceLost) {
                            event_loop.exit();
                        }
                    }
                }
            }
            _ => {}
        }

        self.sync_window();
        self.check_exit(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.sync_window();
        if self.check_exit(event_loop) {
            return;
        }
        self.request_redraw_if_needed();
        let deadline = self.session.as_ref().and_then(Engine::next_deadline);
        if let Some(deadline) = deadline.into_iter().chain(self.waiting_until()).min() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

fn waker(proxy: &EventLoopProxy<UserEvent>) -> Arc<dyn Fn() + Send + Sync> {
    let proxy = proxy.clone();
    Arc::new(move || {
        let _ = proxy.send_event(UserEvent::Wake);
    })
}

fn main() -> ExitCode {
    nvgui_host::init_tracing();
    nvgui_session::crash::install_panic_hook();

    let args = match cli::parse_args(std::env::args().skip(1)) {
        Ok(ParseOutcome::Help) => {
            print!("{}", cli::USAGE);
            return ExitCode::SUCCESS;
        }
        Ok(ParseOutcome::Version) => {
            println!("{}", cli::version());
            return ExitCode::SUCCESS;
        }
        Ok(ParseOutcome::Run(args)) => args,
        Ok(outcome @ (ParseOutcome::Session(_) | ParseOutcome::Connect(_))) => {
            let result = match outcome {
                ParseOutcome::Session(args) => launch::run(args),
                ParseOutcome::Connect(args) => connect::run(&args),
                _ => unreachable!(),
            };
            return match result {
                Ok(code) => code,
                Err(err) => {
                    eprintln!("nvgui: {err:#}");
                    ExitCode::FAILURE
                }
            };
        }
        Err(err) => {
            eprintln!("nvgui: {err}");
            return ExitCode::FAILURE;
        }
    };

    // SAFETY: süreçte henüz başka thread yok.
    unsafe { nvgui_session::limit_drivers() };
    // En uzun iş Neovim'in başlangıcıdır: ilk o açılır, pencere hazırlığı onunla paralel yürür.
    // Olay döngüsü henüz yok; o arada gelen iletiler döngü başlayınca bildirilir.
    let late_proxy = Arc::new(OnceLock::<EventLoopProxy<UserEvent>>::new());
    let wake_proxy = Arc::clone(&late_proxy);
    let startup = match NvimStartup::connect(
        &args.endpoint,
        Arc::new(move || {
            if let Some(proxy) = wake_proxy.get() {
                let _ = proxy.send_event(UserEvent::Wake);
            }
        }),
    ) {
        Ok(startup) => startup,
        Err(err) => {
            eprintln!("nvgui: {err:#}");
            return ExitCode::FAILURE;
        }
    };
    nvgui_session::preload_fonts();
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(el) => el,
        Err(err) => {
            eprintln!("nvgui: olay döngüsü başlatılamadı: {err}");
            return ExitCode::FAILURE;
        }
    };
    // Sürücü yüklenirken başka kütüphane açılamaz; olay döngüsü kendininkileri önce açsın.
    nvgui_session::preload_gpu();
    let proxy = event_loop.create_proxy();
    let _ = late_proxy.set(proxy.clone());
    let _ = proxy.send_event(UserEvent::Wake);
    let km_proxy = proxy.clone();
    let repeat_proxy = proxy.clone();
    let initial_km = keymap::start_keyboard_watcher(
        move |ev| match ev {
            keymap::HostKeymapEvent::Keymap(km) => {
                let _ = km_proxy.send_event(UserEvent::Keymap(km));
            }
            keymap::HostKeymapEvent::Group(group) => {
                let _ = km_proxy.send_event(UserEvent::LayoutGroup(group));
            }
        },
        move |rate, delay| {
            let _ = repeat_proxy.send_event(UserEvent::Repeat(rate, delay));
        },
    );
    let _keymap_watcher = initial_km.watcher;
    let mut app = App::new(args, startup, initial_km.keymap, initial_km.group, proxy);

    if let Err(err) = event_loop.run_app(&mut app) {
        eprintln!("nvgui: olay döngüsü hatası: {err}");
        nvgui_session::crash::report("olay-dongusu", &err.to_string());
        return ExitCode::FAILURE;
    }

    if let Some(err) = app.init_error {
        eprintln!("nvgui: {err:#}");
        nvgui_session::crash::report("baslatma", &format!("{err:#}"));
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
