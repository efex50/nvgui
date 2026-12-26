//! `nvgui`: yerel Wayland/winit penceresinde `Session`'ı çalıştıran giriş noktası.

mod cli;
mod keymap;
mod keys;

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use nvgui_core::geometry::{Point, Size};
use nvgui_core::input::{PlatformEvent, PointerEvent};
use nvgui_session::{Engine, Session, SessionConfig, SessionEvent};
use tracing::level_filters::LevelFilter;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{Ime, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::cli::{CliArgs, ParseOutcome};
use crate::keys::InputTranslator;

const DEFAULT_WIDTH: f64 = 1280.0;
const DEFAULT_HEIGHT: f64 = 720.0;
const DEFAULT_FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667);

#[derive(Debug, Clone)]
enum UserEvent {
    Wake,
    Keymap(String),
    LayoutGroup(u32),
}

struct App {
    args: Option<CliArgs>,
    keymap: Option<String>,
    layout_group: u32,
    group_detector: keymap::LayoutGroupDetector,
    proxy: EventLoopProxy<UserEvent>,
    window: Option<Arc<Window>>,
    session: Option<Session>,
    input: InputTranslator,
    window_size: Size,
    scale_factor: f64,
    dirty: bool,
    occluded: bool,
    init_error: Option<anyhow::Error>,
}

impl App {
    fn new(
        args: CliArgs,
        keymap: Option<String>,
        layout_group: u32,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Self {
        let mut group_detector = keymap::LayoutGroupDetector::default();
        if let Some(km) = &keymap {
            group_detector.set_keymap(km);
        }
        group_detector.set_group(layout_group);
        Self {
            args: Some(args),
            keymap,
            layout_group,
            group_detector,
            proxy,
            window: None,
            session: None,
            input: InputTranslator::default(),
            window_size: Size::default(),
            scale_factor: 1.0,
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

    fn sync_title(&mut self) {
        if let (Some(window), Some(session)) = (&self.window, &mut self.session)
            && let Some(title) = session.take_title_update()
        {
            window.set_title(&title);
        }
        if let (Some(window), Some(session)) = (&self.window, &mut self.session)
            && let Some(cursor) = session.take_cursor_update()
        {
            window.set_cursor_visible(cursor.is_some());
            if let Some(name) = cursor {
                let icon: winit::window::CursorIcon = name.parse().unwrap_or_default();
                window.set_cursor(icon);
            }
        }
    }

    fn can_draw(&self) -> bool {
        !self.occluded && self.window_size.width > 0 && self.window_size.height > 0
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
        let Some(args) = self.args.take() else {
            return;
        };

        let attrs = Window::default_attributes()
            .with_title("nvgui")
            .with_inner_size(LogicalSize::new(DEFAULT_WIDTH, DEFAULT_HEIGHT));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                self.init_error = Some(anyhow::Error::from(err).context("pencere oluşturulamadı"));
                event_loop.exit();
                return;
            }
        };
        window.set_ime_allowed(true);

        let phys = window.inner_size();
        let size = Size {
            width: phys.width,
            height: phys.height,
        };
        let scale = window.scale_factor();
        let proxy = self.proxy.clone();
        let waker = Arc::new(move || {
            let _ = proxy.send_event(UserEvent::Wake);
        });

        let frame_interval = window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .filter(|&mhz| mhz > 0)
            .map(|mhz| Duration::from_nanos(1_000_000_000_000 / u64::from(mhz)))
            .unwrap_or(DEFAULT_FRAME_INTERVAL);

        let mut cfg = SessionConfig::new(args.endpoint, size, waker);
        cfg.lua_dir = args.lua_dir;
        cfg.output_scale = scale;
        cfg.font_family = args.font_family;
        cfg.font_size = args.font_size;
        cfg.keymap = self.keymap.take();
        cfg.frame_interval = frame_interval;

        let mut session = match Session::new_window(cfg, Arc::clone(&window)) {
            Ok(s) => s,
            Err(err) => {
                self.init_error = Some(err);
                event_loop.exit();
                return;
            }
        };
        if self.layout_group != 0 {
            session.set_layout_group(self.layout_group);
        }

        self.window_size = size;
        self.scale_factor = scale;
        session.pump();
        self.dirty = true;
        self.window = Some(window);
        self.session = Some(session);
        self.sync_title();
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
            self.sync_title();
            self.request_redraw_if_needed();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Wake => {
                if let Some(session) = &mut self.session
                    && session.pump()
                {
                    self.dirty = true;
                }
                if self.check_exit(event_loop) {
                    return;
                }
                self.sync_title();
                self.request_redraw_if_needed();
            }
            UserEvent::Keymap(km) => {
                self.group_detector.set_keymap(&km);
                self.layout_group = self.group_detector.current_group();
                if let Some(session) = &mut self.session {
                    tracing::info!("host XKB keymap güncellendi");
                    session.set_keymap(km);
                } else {
                    self.keymap = Some(km);
                }
            }
            UserEvent::LayoutGroup(group) => {
                self.group_detector.set_group(group);
                self.layout_group = self.group_detector.current_group();
                if let Some(session) = &mut self.session {
                    tracing::info!(
                        group = self.layout_group,
                        "host klavye düzen grubu güncellendi"
                    );
                    session.set_layout_group(self.layout_group);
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
        match event {
            WindowEvent::CloseRequested => {
                self.dispatch_platform(PlatformEvent::CloseRequested);
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                if !occluded {
                    self.request_redraw_if_needed();
                }
            }
            WindowEvent::Resized(phys) => {
                self.window_size = Size {
                    width: phys.width,
                    height: phys.height,
                };
                let scale = self.scale_factor;
                self.dispatch_platform(PlatformEvent::Resize {
                    size: self.window_size,
                    scale,
                });
                self.update_frame_interval();
                self.request_redraw_if_needed();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale_factor = scale_factor;
                if let Some(window) = &self.window {
                    let phys = window.inner_size();
                    self.window_size = Size {
                        width: phys.width,
                        height: phys.height,
                    };
                }
                self.dispatch_platform(PlatformEvent::Resize {
                    size: self.window_size,
                    scale: scale_factor,
                });
                self.update_frame_interval();
                self.request_redraw_if_needed();
            }
            WindowEvent::Focused(focused) => {
                if !focused {
                    self.input.focus_lost();
                }
                self.dispatch_platform(PlatformEvent::Focus(focused));
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.input.set_modifiers(mods.state());
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                let key = self.input.translate_key(&event);
                if key.pressed
                    && !key.repeat
                    && !key.modifiers.ctrl
                    && !key.modifiers.alt
                    && !key.modifiers.logo
                    && !self.input.is_altgr_down()
                    && let winit::keyboard::Key::Character(s) = &event.logical_key
                    && s.chars().count() == 1
                    && let Some(ch) = s.chars().next()
                    && !ch.is_control()
                    && let Some(group) =
                        self.group_detector
                            .observe_key(key.evdev, ch, key.modifiers.shift)
                {
                    self.layout_group = group;
                    tracing::info!(group, "host klavye düzen grubu güncellendi");
                    if let Some(session) = &mut self.session {
                        session.set_layout_group(group);
                    }
                }
                self.dispatch_platform(PlatformEvent::Key(key));
            }
            WindowEvent::Ime(Ime::Commit(text)) if !text.is_empty() => {
                self.dispatch_platform(PlatformEvent::ImeCommit(text));
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.dispatch_platform(PlatformEvent::Pointer(PointerEvent::Motion {
                    position: Point {
                        x: position.x as f32,
                        y: position.y as f32,
                    },
                }));
            }
            WindowEvent::CursorLeft { .. } => {
                self.dispatch_platform(PlatformEvent::Pointer(PointerEvent::Leave));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(ev) = keys::translate_mouse_button(button, state) {
                    self.dispatch_platform(PlatformEvent::Pointer(ev));
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if let Some(ev) = keys::translate_scroll(delta) {
                    self.dispatch_platform(PlatformEvent::Pointer(ev));
                }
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
                self.sync_title();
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

        self.sync_title();
        self.check_exit(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.sync_title();
        if self.check_exit(event_loop) {
            return;
        }
        self.request_redraw_if_needed();
        if let Some(deadline) = self.session.as_ref().and_then(Engine::next_deadline) {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

fn init_tracing() {
    let level = match std::env::var("NVGUI_LOG") {
        Ok(val) => match val.trim().to_ascii_lowercase().as_str() {
            "" | "info" => LevelFilter::INFO,
            "trace" => LevelFilter::TRACE,
            "debug" => LevelFilter::DEBUG,
            "warn" | "warning" => LevelFilter::WARN,
            "error" => LevelFilter::ERROR,
            "off" => LevelFilter::OFF,
            other => {
                // `crate=level` gibi bileşik yönergelerde ilk seviyeyi yakala.
                if other.contains("trace") {
                    LevelFilter::TRACE
                } else if other.contains("debug") {
                    LevelFilter::DEBUG
                } else if other.contains("warn") {
                    LevelFilter::WARN
                } else if other.contains("error") {
                    LevelFilter::ERROR
                } else {
                    LevelFilter::INFO
                }
            }
        },
        Err(_) => LevelFilter::WARN,
    };

    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(level)
        .init();
}

fn main() -> ExitCode {
    init_tracing();

    let args = match cli::parse_args(std::env::args().skip(1)) {
        Ok(ParseOutcome::Help) => {
            print!("{}", cli::USAGE);
            return ExitCode::SUCCESS;
        }
        Ok(ParseOutcome::Run(args)) => args,
        Err(err) => {
            eprintln!("nvgui: {err}");
            return ExitCode::FAILURE;
        }
    };

    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(el) => el,
        Err(err) => {
            eprintln!("nvgui: olay döngüsü başlatılamadı: {err}");
            return ExitCode::FAILURE;
        }
    };
    let proxy = event_loop.create_proxy();
    let km_proxy = proxy.clone();
    let initial_km = keymap::start_keymap_watcher(move |ev| match ev {
        keymap::HostKeymapEvent::Keymap(km) => {
            let _ = km_proxy.send_event(UserEvent::Keymap(km));
        }
        keymap::HostKeymapEvent::Group(group) => {
            let _ = km_proxy.send_event(UserEvent::LayoutGroup(group));
        }
    });
    let _keymap_watcher = initial_km.watcher;
    let mut app = App::new(args, initial_km.keymap, initial_km.group, proxy);

    if let Err(err) = event_loop.run_app(&mut app) {
        eprintln!("nvgui: olay döngüsü hatası: {err}");
        return ExitCode::FAILURE;
    }

    if let Some(err) = app.init_error {
        eprintln!("nvgui: {err:#}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
