//! Oturum durum makinesi: Neovim RPC, gömülü Wayland compositor, canvas sunucusu,
//! sahne kurucu, girdi yönlendirici ve wgpu renderer'ı tek çatı altında birleştirir.

mod transfer;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use nvgui_core::build::{SceneInput, build_scene};
use nvgui_core::embed::{EmbedSpec, Embeds, scan_into};
use nvgui_core::escape::{default_sequences, parse_sequence};
use nvgui_core::geometry::{Point, Rect, Size};
use nvgui_core::grid::Grids;
use nvgui_core::hit::{Hit, hit_test};
use nvgui_core::id::{BufId, GridId, ImageKey, PartId, SurfaceId, SurfaceRef, WinId};
use nvgui_core::input::{InputMode, InputTarget, Modifiers, PlatformEvent, PointerEvent};
use nvgui_core::router::{BTN_LEFT, InputRouter, Route};
use nvgui_core::scene::{Draw, Scene};
use nvgui_core::surface::{SurfaceKind, SurfaceState};
use nvgui_core::table::SurfaceTable;
use nvgui_core::ui::{Cell, Environment, InputConfig, LuaEvent, UiOp};
use nvgui_core::viewport::ViewportState;
use nvgui_gpu::{
    GpuError, Offscreen, Options as GpuOptions, Renderer, WgpuRenderer, WindowSurface,
};
use nvgui_ipc::canvas::Viewport as IpcViewport;
use nvgui_ipc::canvas::{Pointer as CanvasPointer, PointerKind, Scroll as CanvasScroll};
use nvgui_ipc::server::{CanvasCmd, CanvasEvent, CanvasServer};
use nvgui_nvim::{Endpoint, MouseAction, MouseButton, NvimClient, NvimError, NvimEvent, RequestId};
use nvgui_wayland::{Config as WaylandConfig, SpawnSpec, WaylandCmd, WaylandEvent, WaylandHandle};
use rmpv::Value;

use crate::canvas::{CanvasProcess, ensure_runtime_dir};
use crate::{Engine, SessionEvent};

const DEFAULT_TITLE: &str = "nvgui";
const PROTOCOL_VERSION: u64 = 1;
/// Kendiliğinden kopan üreticinin çıkış kodu için en uzun bekleme.
const EXIT_CODE_GRACE: Duration = Duration::from_millis(100);
/// Kendiliğinden kopan üreticinin çıkış kodunu yoklama aralığı.
const EXIT_CODE_POLL_INTERVAL: Duration = Duration::from_millis(5);
/// Tek `pump()` çağrısında işlenecek en fazla canvas olayı.
const MAX_CANVAS_EVENTS_PER_PUMP: usize = 256;
/// Neovim bu sürede yanıt vermezse açılış beklemeden sürer.
const EARLY_ATTACH_WAIT: Duration = Duration::from_secs(1);
const INIT_POLL_INTERVAL: Duration = Duration::from_millis(100);
const DEFAULT_FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667);

const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;

const LUA_ATTACH_SCRIPT: &str = r#"
local a = {...}
local dir = a[1]
if type(dir) == "string" and dir ~= "" then
  local found = false
  for _, p in ipairs(vim.api.nvim_list_runtime_paths()) do
    if p == dir then
      found = true
      break
    end
  end
  if not found then
    vim.opt.runtimepath:prepend(dir)
  end
end
return require("nvgui")._attach(a[2], a[3])
"#;

const LUA_ON_STATE_SCRIPT: &str =
    r#"local a = {...}; return require("nvgui")._on_state(a[1], a[2], a[3])"#;
const LUA_ON_MESSAGE_SCRIPT: &str =
    r#"local a = {...}; return require("nvgui")._on_message(a[1], a[2])"#;
const LUA_ON_VIEWPORT_SCRIPT: &str =
    r#"local a = {...}; return require("nvgui")._on_viewport(a[1], a[2], a[3], a[4])"#;

pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub struct SessionConfig {
    pub endpoint: Endpoint,
    /// Varsayılan: `$XDG_RUNTIME_DIR/nvgui/<pid>`, 0700 izinli, çıkışta temizlenir.
    pub runtime_dir: Option<PathBuf>,
    /// `lua/nvgui/init.lua` içeren üst dizin (`runtimepath`'e eklenir).
    pub lua_dir: Option<PathBuf>,
    /// Neovim başka bir makinede: yalnızca arayüz çizilir. Eklenti yüklenmez ve oradan gelen
    /// istekler yok sayılır; yoksa uzak taraf bu makinede program başlatabilirdi.
    pub ui_only: bool,
    /// `ui_only` iken masaüstü panosu uzak Neovim'e açılsın (`--clipboard`).
    pub share_clipboard: bool,
    pub output_size: Size,
    pub output_scale: f64,
    pub font_family: String,
    /// Mantıksal font boyutu (fiziksel piksel = `font_size * output_scale`).
    pub font_size: f32,
    pub keymap: Option<String>,
    pub waker: Waker,
    /// Wayland `FrameTick` üst sınır aralığı (monitör yenileme hızından).
    pub frame_interval: Duration,
}

impl SessionConfig {
    pub fn new(endpoint: Endpoint, output_size: Size, waker: Waker) -> Self {
        Self {
            endpoint,
            runtime_dir: None,
            lua_dir: None,
            ui_only: false,
            share_clipboard: false,
            output_size,
            output_scale: 1.0,
            font_family: "monospace".to_owned(),
            font_size: 14.0,
            keymap: None,
            waker,
            frame_interval: DEFAULT_FRAME_INTERVAL,
        }
    }
}

enum PendingRequest {
    ApiInfo,
    Attach,
    UiAttach,
    CloseConfirm,
}

enum PendingMapping {
    WinBuf { win: WinId, buf: BufId },
    WinClosed(WinId),
}

struct CanvasMeta {
    pointer_drag: Option<bool>,
    pointer_local: Option<Point>,
    drag: bool,
    pointer: Option<Point>,
    /// Basış üreticiye gitti; bırakışta yeniden gönderilmesin.
    press_sent: bool,
    buf: BufId,
    proc: Option<CanvasProcess>,
    connected: bool,
    visible: bool,
    content_size: Option<Size>,
    buf_size: Option<Size>,
    last_sent_size: Option<Size>,
    last_sent_scale: Option<f64>,
    last_sent_vp: Option<IpcViewport>,
    last_sent_visible: Option<bool>,
}

/// Taşınan uygulama hazır olana dek buffer'ın eski görüntüsü durur, yeni kareler gölgede birikir.
struct Cover {
    shadow: SurfaceRef,
    done: bool,
}

struct WaylandMeta {
    buf: BufId,
    visible: bool,
    mapped: bool,
    has_frame: bool,
    buf_size: Option<Size>,
    last_sent_size: Option<Size>,
    last_sent_visible: Option<bool>,
}

struct EmbedSync {
    visible: bool,
    size: Option<Size>,
}

struct PendingDisconnect {
    sref: SurfaceRef,
    buf: BufId,
    proc: CanvasProcess,
    deadline: Instant,
    next_poll: Instant,
}

pub struct Session {
    transfer: transfer::Transfer,
    nvim: Option<NvimClient>,
    early_events: VecDeque<NvimEvent>,
    created_at: Instant,
    content_shown: bool,
    is_remote_server: bool,
    wayland: Option<WaylandHandle>,
    canvas_server: Option<CanvasServer>,
    renderer: WgpuRenderer,
    window_surface: Option<WindowSurface>,

    runtime_dir: PathBuf,
    owns_runtime_dir: bool,
    lua_dir: Option<PathBuf>,
    share_clipboard: bool,
    ui_only: bool,
    waker: Waker,
    output_size: Size,
    output_scale: f64,
    font_family: String,
    font_size: f32,
    /// Yakınlaştırma sıfırlanınca dönülen boyut.
    base_font_size: f32,
    /// Komut satırındaki font; `guifont` boşalınca dönülür.
    initial_font: (String, f32),
    frame_interval: Duration,

    pending_grids: Grids,
    published_grids: Grids,
    grids_dirty_since_flush: bool,
    in_redraw_batch: bool,
    scene_dirty: bool,
    redraw_needed: bool,
    scene: Scene,

    pub(crate) reports: crate::reports::Reports,
    table: SurfaceTable,
    embeds: Embeds,
    pending_mappings: Vec<PendingMapping>,
    router: InputRouter,
    /// Sürüklenen canvas'ın Neovim penceresi.
    canvas_drag_win: Option<WinId>,
    cursor_update: Option<Option<&'static str>>,
    /// Pencereye iletilecek tam ekran isteği; `Some(None)` tersine çevirir.
    fullscreen_request: Option<Option<bool>>,
    ime: bool,
    sent_ime: Option<bool>,
    parts: HashMap<SurfaceId, Vec<(PartId, Rect)>>,
    image_sizes: HashMap<ImageKey, Size>,
    canvas_meta: HashMap<SurfaceRef, CanvasMeta>,
    wayland_meta: HashMap<SurfaceRef, WaylandMeta>,
    covers: HashMap<SurfaceRef, Cover>,
    /// Süreci başka buffer'a taşınmış, son karesi duran surface'ler.
    stills: HashSet<SurfaceRef>,
    #[cfg(test)]
    stop_wayland_cmds_for_test: Vec<WaylandCmd>,
    #[cfg(test)]
    wayland_cmds_for_test: Vec<WaylandCmd>,
    closing_producers: Vec<CanvasProcess>,
    pending_disconnects: Vec<PendingDisconnect>,
    producer_viewports: HashMap<WinId, ViewportState>,

    pending_requests: HashMap<RequestId, PendingRequest>,
    nvim_chan: Option<u64>,
    ui_attached: bool,
    /// Bağlı terminal UI'ları; boş değilse grafik UI ayrıktır.
    foreign_uis: HashSet<u64>,
    /// Kareyi gösteren biri var mı; yoksa uygulamalara çizim ritmi verilmez.
    output_visible: bool,
    attached_grid_size: (u32, u32),

    last_pointer_pos: Point,
    /// Odak bildirimi gönderilmiş canvas.
    canvas_focus: Option<SurfaceRef>,
    last_mouse_cell: Option<(GridId, u32, u32)>,
    nvim_drag_button: Option<MouseButton>,
    /// Yüzen pencerenin kenarından başlayan sürükleme ekran koordinatıyla iletilir:
    /// pencere dışına taşan hareket grid koordinatında ifade edilemez.
    nvim_screen_drag: bool,
    current_modifiers: Modifiers,

    should_exit: bool,
    device_lost: bool,
    nvim_title: String,
    last_title: String,
    title_dirty: bool,
    last_frame_tick: Instant,
    init_poll_at: Option<Instant>,
}

/// Pencere ve renderer hazırlanırken kurulan Neovim bağlantısı.
pub struct NvimStartup {
    nvim: NvimClient,
    pending: HashMap<RequestId, PendingRequest>,
    events: VecDeque<NvimEvent>,
    chan: Option<u64>,
    attached_grid: Option<(u32, u32)>,
    started_at: Instant,
}

impl NvimStartup {
    pub fn connect(endpoint: &Endpoint, waker: Waker) -> Result<Self> {
        let started_at = Instant::now();
        let nvim =
            NvimClient::connect(endpoint.clone(), waker).context("neovim bağlantısı kurulamadı")?;
        let id = nvim
            .request("nvim_get_api_info", Vec::new())
            .context("nvim_get_api_info gönderilemedi")?;
        Ok(Self {
            nvim,
            pending: HashMap::from([(id, PendingRequest::ApiInfo)]),
            events: VecDeque::new(),
            chan: None,
            attached_grid: None,
            started_at,
        })
    }

    /// Kendi başlattığımız Neovim, ayarlarını UI bağlanınca yükler. GPU'yu beklemeden bağlanınca
    /// iki iş paralel yürür. Yetişmezse kalan adımlar `pump` ile sürer.
    fn attach_early(&mut self, config: &SessionConfig, cell: Size) {
        if !matches!(config.endpoint, Endpoint::Embed { .. }) {
            return;
        }
        let deadline = Instant::now() + EARLY_ATTACH_WAIT;
        let chan = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Some(ev) = self.nvim.recv_timeout(left) else {
                return;
            };
            if let NvimEvent::Reply(id, Ok(val)) = &ev
                && matches!(self.pending.get(id), Some(PendingRequest::ApiInfo))
                && let Some(chan) = val
                    .as_array()
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_u64)
            {
                self.pending.remove(id);
                break chan;
            }
            self.events.push_back(ev);
        };
        self.chan = Some(chan);
        if !config.ui_only {
            match request_attach(&self.nvim, config.lua_dir.as_deref(), chan, true) {
                Ok(id) => {
                    self.pending.insert(id, PendingRequest::Attach);
                }
                Err(err) => tracing::error!(error = %err, "nvgui._attach gönderilemedi"),
            }
        } else if config.share_clipboard {
            install_remote_clipboard(&self.nvim, chan);
        }
        let grid = compute_grid_size(config.output_size, cell);
        match request_ui_attach(&self.nvim, grid) {
            Ok(id) => {
                self.pending.insert(id, PendingRequest::UiAttach);
                self.attached_grid = Some(grid);
            }
            Err(err) => tracing::error!(error = %err, "nvim_ui_attach gönderilemedi"),
        }
    }
}

/// Uzak Neovim'de nvgui eklentisi olmayabilir; pano sağlayıcısı tek parça olarak yollanır.
fn install_remote_clipboard(nvim: &NvimClient, chan: u64) {
    let code = concat!(
        "local M = (function()\n",
        include_str!("../../../lua/nvgui/clipboard.lua"),
        "\nend)()\nlocal chan = ...\nM.install(function() return chan end, true)",
    );
    if let Err(err) = nvim.notify(
        "nvim_exec_lua",
        vec![code.into(), Value::Array(vec![chan.into()])],
    ) {
        tracing::warn!(error = %err, "pano sağlayıcısı kurulamadı");
    }
}

fn request_attach(
    nvim: &NvimClient,
    lua_dir: Option<&std::path::Path>,
    chan: u64,
    owner: bool,
) -> Result<RequestId, NvimError> {
    let lua_dir_val = lua_dir
        .map(|p| Value::from(p.to_string_lossy().into_owned()))
        .unwrap_or(Value::Nil);
    let caps = Value::Map(vec![
        (Value::from("rgb"), Value::from(true)),
        (Value::from("ext_linegrid"), Value::from(true)),
        (Value::from("ext_multigrid"), Value::from(true)),
        ("version".into(), env!("CARGO_PKG_VERSION").into()),
        (Value::from("owner"), Value::from(owner)),
        (
            Value::from("protocol_version"),
            Value::from(PROTOCOL_VERSION),
        ),
    ]);
    nvim.request(
        "nvim_exec_lua",
        vec![
            Value::from(LUA_ATTACH_SCRIPT),
            Value::Array(vec![lua_dir_val, Value::from(chan), caps]),
        ],
    )
}

fn request_ui_attach(nvim: &NvimClient, (cols, rows): (u32, u32)) -> Result<RequestId, NvimError> {
    let opts = Value::Map(vec![
        (Value::from("rgb"), Value::from(true)),
        (Value::from("ext_linegrid"), Value::from(true)),
        (Value::from("ext_multigrid"), Value::from(true)),
    ]);
    nvim.request(
        "nvim_ui_attach",
        vec![Value::from(cols), Value::from(rows), opts],
    )
}

impl Session {
    pub fn new_window(
        config: SessionConfig,
        mut startup: NvimStartup,
        target: impl Into<wgpu::SurfaceTarget<'static>> + Clone + Send,
    ) -> Result<Self> {
        let opts = font_options(&config.font_family, config.font_size, config.output_scale);
        let (renderer, window_surface) =
            WgpuRenderer::for_window(target, config.output_size, opts, |cell| {
                startup.attach_early(&config, cell);
            })
            .context("pencere renderer'ı oluşturulamadı")?;
        Self::from_renderer(config, startup, renderer, Some(window_surface))
    }

    pub fn new_headless(config: SessionConfig, format: wgpu::TextureFormat) -> Result<Self> {
        let opts = font_options(&config.font_family, config.font_size, config.output_scale);
        let mut startup = NvimStartup::connect(&config.endpoint, Arc::clone(&config.waker))?;
        let renderer = WgpuRenderer::headless_with(opts, format, |cell| {
            startup.attach_early(&config, cell);
        })
        .context("headless renderer oluşturulamadı")?;
        Self::from_renderer(config, startup, renderer, None)
    }

    fn from_renderer(
        config: SessionConfig,
        startup: NvimStartup,
        renderer: WgpuRenderer,
        window_surface: Option<WindowSurface>,
    ) -> Result<Self> {
        tracing::info!(gecen = ?startup.started_at.elapsed(), "renderer hazır");
        let (runtime_dir, owns_runtime_dir) = ensure_runtime_dir(config.runtime_dir)?;
        let canvas_server = match CanvasServer::bind(&runtime_dir, Arc::clone(&config.waker)) {
            Ok(srv) => srv,
            Err(err) => {
                if owns_runtime_dir {
                    let _ = std::fs::remove_dir_all(&runtime_dir);
                }
                return Err(err).context("canvas sunucusu başlatılamadı");
            }
        };
        let wayland = match nvgui_wayland::start_in_background(WaylandConfig {
            runtime_dir: runtime_dir.clone(),
            waker: Arc::clone(&config.waker),
            output_size: config.output_size,
            keymap: config.keymap,
            dmabuf: renderer.dmabuf_support(),
        }) {
            Ok(wl) => wl,
            Err(err) => {
                drop(canvas_server);
                if owns_runtime_dir {
                    let _ = std::fs::remove_dir_all(&runtime_dir);
                }
                return Err(err).context("gömülü wayland compositor başlatılamadı");
            }
        };
        let is_remote_server = matches!(config.endpoint, Endpoint::Socket(_));
        tracing::info!(gecen = ?startup.started_at.elapsed(), "oturum hazır");

        let mut session = Self {
            transfer: transfer::Transfer::new(config.waker.clone()),
            nvim: Some(startup.nvim),
            early_events: startup.events,
            created_at: startup.started_at,
            content_shown: false,
            is_remote_server,
            wayland: Some(wayland),
            canvas_server: Some(canvas_server),
            renderer,
            window_surface,
            runtime_dir,
            owns_runtime_dir,
            lua_dir: config.lua_dir,
            ui_only: config.ui_only,
            share_clipboard: config.share_clipboard,
            waker: config.waker,
            output_size: config.output_size,
            output_scale: sanitize_scale(config.output_scale),
            initial_font: (
                config.font_family.clone(),
                sanitize_font_size(config.font_size),
            ),
            font_family: config.font_family,
            font_size: sanitize_font_size(config.font_size),
            base_font_size: sanitize_font_size(config.font_size),
            frame_interval: config
                .frame_interval
                .clamp(Duration::from_millis(4), Duration::from_millis(100)),
            pending_grids: Grids::default(),
            published_grids: Grids::default(),
            grids_dirty_since_flush: false,
            in_redraw_batch: false,
            scene_dirty: false,
            redraw_needed: false,
            scene: Scene::default(),
            reports: Default::default(),
            table: SurfaceTable::new(),
            embeds: Embeds::new(),
            pending_mappings: Vec::new(),
            router: InputRouter::new(),
            canvas_drag_win: None,
            cursor_update: None,
            fullscreen_request: None,
            ime: false,
            sent_ime: Some(false),
            parts: HashMap::new(),
            image_sizes: HashMap::new(),
            canvas_meta: HashMap::new(),
            wayland_meta: HashMap::new(),
            covers: HashMap::new(),
            stills: HashSet::new(),
            #[cfg(test)]
            stop_wayland_cmds_for_test: Vec::new(),
            #[cfg(test)]
            wayland_cmds_for_test: Vec::new(),
            closing_producers: Vec::new(),
            pending_disconnects: Vec::new(),
            producer_viewports: HashMap::new(),
            pending_requests: startup.pending,
            nvim_chan: startup.chan,
            ui_attached: startup.attached_grid.is_some(),
            foreign_uis: HashSet::new(),
            output_visible: true,
            attached_grid_size: startup.attached_grid.unwrap_or((0, 0)),
            last_pointer_pos: Point::default(),
            canvas_focus: None,
            last_mouse_cell: None,
            nvim_drag_button: None,
            nvim_screen_drag: false,
            current_modifiers: Modifiers::default(),
            should_exit: false,
            device_lost: false,
            nvim_title: String::new(),
            last_title: DEFAULT_TITLE.to_owned(),
            title_dirty: false,
            last_frame_tick: Instant::now(),
            init_poll_at: None,
        };

        session.rebuild_scene();
        Ok(session)
    }

    pub fn set_frame_interval(&mut self, interval: Duration) {
        self.frame_interval = interval.clamp(Duration::from_millis(4), Duration::from_millis(100));
    }

    /// Başsız oturumda pencere bağlanınca/ayrılınca çağrılır.
    pub fn set_output_visible(&mut self, visible: bool) {
        if visible && !self.output_visible {
            // Yeni pencere önceki pencerenin ayarını bilmiyor.
            self.sent_ime = None;
        }
        self.output_visible = visible;
    }

    pub fn set_keymap(&mut self, keymap: String) {
        if let Some(wl) = &self.wayland {
            wl.send(WaylandCmd::Keymap(keymap));
        }
    }

    /// Gömülü uygulamalar tuşu host'un hızıyla tekrarlar.
    pub fn set_repeat_info(&mut self, rate: i32, delay: i32) {
        if let Some(wl) = &self.wayland {
            wl.send(WaylandCmd::RepeatInfo { rate, delay });
        }
    }

    pub fn set_layout_group(&mut self, group: u32) {
        if let Some(wl) = &self.wayland {
            wl.send(WaylandCmd::LayoutGroup(group));
        }
    }

    pub fn should_exit(&self) -> bool {
        self.should_exit || self.device_lost
    }

    pub fn is_ui_attached(&self) -> bool {
        self.ui_attached
    }

    pub fn mode(&self) -> InputMode {
        self.router.mode()
    }

    pub fn title(&self) -> &str {
        &self.last_title
    }

    pub fn take_title_update(&mut self) -> Option<String> {
        if self.title_dirty {
            self.title_dirty = false;
            Some(self.last_title.clone())
        } else {
            None
        }
    }

    /// Host'a uygulanacak yeni imleç: `Some(None)` gizle, `Some(Some(ad))` CSS adı.
    pub fn take_cursor_update(&mut self) -> Option<Option<&'static str>> {
        self.cursor_update.take()
    }

    /// `Some(None)`: pencerenin durumunu tersine çevir.
    pub fn take_fullscreen_request(&mut self) -> Option<Option<bool>> {
        self.fullscreen_request.take()
    }

    pub fn take_ime_update(&mut self) -> Option<bool> {
        if self.sent_ime == Some(self.ime) {
            return None;
        }
        self.sent_ime = Some(self.ime);
        self.sent_ime
    }

    pub fn cell_size(&self) -> Size {
        self.renderer.cell_size()
    }

    pub fn published_grids(&self) -> &Grids {
        &self.published_grids
    }

    pub fn runtime_dir(&self) -> &std::path::Path {
        &self.runtime_dir
    }

    pub fn table(&self) -> &SurfaceTable {
        &self.table
    }

    pub fn active_canvas_count(&self) -> usize {
        self.canvas_meta.len()
    }

    pub fn active_wayland_count(&self) -> usize {
        self.wayland_meta.len()
    }

    #[cfg(test)]
    pub(crate) fn send_command_for_test(&self, cmd: &str) {
        if let Some(nvim) = &self.nvim {
            let _ = nvim.notify("nvim_command", vec![Value::from(cmd)]);
        }
    }

    #[cfg(test)]
    pub(crate) fn exec_lua_for_test(&self, code: &str) {
        if let Some(nvim) = &self.nvim {
            let _ = nvim.notify(
                "nvim_exec_lua",
                vec![Value::from(code), Value::Array(vec![])],
            );
        }
    }

    #[cfg(test)]
    pub(crate) fn kill_compositor_for_test(&mut self) {
        if let Some(wl) = &self.wayland {
            wl.send(WaylandCmd::Shutdown);
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while wl.is_alive() && Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(!wl.is_alive());
        }
    }

    #[cfg(test)]
    pub(crate) fn canvas_pids_for_test(&self) -> Vec<(BufId, u32)> {
        self.canvas_meta
            .values()
            .filter_map(|m| m.proc.as_ref().map(|p| (m.buf, p.pid())))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn lua_event_for_test(&mut self, event: LuaEvent) {
        self.handle_lua_event(event);
    }

    #[cfg(test)]
    pub(crate) fn wayland_event_for_test(&mut self, event: WaylandEvent) {
        self.handle_wayland_event(event);
    }

    #[cfg(test)]
    pub(crate) fn has_closing_producers_for_test(&self) -> bool {
        !self.closing_producers.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn has_pending_disconnects_for_test(&self) -> bool {
        !self.pending_disconnects.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn pump_canvas_for_test(
        &mut self,
        mut next: impl FnMut() -> Option<CanvasEvent>,
    ) -> bool {
        self.drain_canvas_events_with(|_| next());
        std::mem::take(&mut self.redraw_needed)
    }

    #[cfg(test)]
    pub(crate) fn canvas_event_for_test(&mut self, event: CanvasEvent) {
        self.handle_canvas_event(event);
    }

    #[cfg(test)]
    pub(crate) fn image_size_for_test(&self, key: &ImageKey) -> Option<Size> {
        self.image_sizes.get(key).copied()
    }

    #[cfg(test)]
    pub(crate) fn parts_for_test(&self, id: SurfaceId) -> Option<&[(PartId, Rect)]> {
        self.parts.get(&id).map(Vec::as_slice)
    }

    #[cfg(test)]
    pub(crate) fn take_stop_wayland_cmds_for_test(&mut self) -> Vec<WaylandCmd> {
        std::mem::take(&mut self.stop_wayland_cmds_for_test)
    }

    #[cfg(test)]
    pub(crate) fn take_wayland_cmds_for_test(&mut self) -> Vec<WaylandCmd> {
        std::mem::take(&mut self.wayland_cmds_for_test)
    }

    #[cfg(test)]
    pub(crate) fn apply_attach_snapshot_for_test(&mut self, snapshot: &Value) {
        self.apply_attach_snapshot(snapshot);
    }

    #[cfg(test)]
    pub(crate) fn clear_keyboard_focus_for_test(&mut self) {
        let routes = self.router.set_keyboard_focus(None);
        self.apply_routes(routes);
    }

    #[cfg(test)]
    pub(crate) fn stats_surface_fps_for_test(&mut self, buf: BufId) -> Option<u64> {
        let resp = self.reports.response(0, &self.table, &self.published_grids);
        let Value::Map(top) = resp else {
            return None;
        };
        let Some(Value::Array(rows)) = map_get(&top, "surfaces") else {
            return None;
        };
        for row in rows {
            let Value::Map(fields) = row else {
                continue;
            };
            if map_get(fields, "buf").and_then(as_i64) == Some(buf.0) {
                return map_get(fields, "fps").and_then(as_i64).map(|v| v as u64);
            }
        }
        None
    }

    pub fn create_offscreen(&self, size: Size) -> Result<Offscreen, GpuError> {
        Offscreen::new(&self.renderer, size)
    }

    pub fn render_offscreen(&mut self, target: &Offscreen) -> Result<(), GpuError> {
        let start = self.reports.stats.as_ref().map(|_| Instant::now());
        self.renderer
            .render(&self.scene, &self.published_grids, target.view())?;
        if let (Some(stats), Some(start)) = (&mut self.reports.stats, start) {
            stats.frame(start);
        }
        Ok(())
    }

    pub fn read_offscreen(&self, target: &Offscreen) -> Result<Vec<u8>, GpuError> {
        target.read_rgba(&self.renderer)
    }

    /// Kareyi texture biçiminde, sıkışık olarak `out`'a okur.
    pub fn read_offscreen_into(&self, target: &Offscreen, out: &mut [u8]) -> Result<(), GpuError> {
        target.read_into(&self.renderer, out)
    }

    /// Neovim'in ilk ekranı geldi.
    pub fn has_content(&self) -> bool {
        !self.published_grids.grids.is_empty()
    }

    pub fn render_window(&mut self) -> Result<bool, GpuError> {
        let Some(ws) = &self.window_surface else {
            return Ok(false);
        };
        let start = self.reports.stats.as_ref().map(|_| Instant::now());
        let Some(frame) = ws.acquire(&self.renderer)? else {
            return Ok(false);
        };
        self.renderer
            .render(&self.scene, &self.published_grids, frame.view())?;
        frame.present(&self.renderer);
        if let (Some(stats), Some(start)) = (&mut self.reports.stats, start) {
            stats.frame(start);
        }
        if !self.content_shown && !self.published_grids.grids.is_empty() {
            self.content_shown = true;
            tracing::info!(
                ms = self.created_at.elapsed().as_millis() as u64,
                "ilk içerik çizildi"
            );
        }
        Ok(true)
    }

    /// Tüm alt sistem kuyruklarını bloklamadan boşaltır. Yeniden çizim gerekiyorsa `true`.
    pub fn pump(&mut self) -> bool {
        while let Some(ev) = self
            .early_events
            .pop_front()
            .or_else(|| self.nvim.as_ref().and_then(NvimClient::try_recv))
        {
            self.handle_nvim_event(ev);
        }
        while let Some(ev) = self.wayland.as_ref().and_then(WaylandHandle::try_recv) {
            self.handle_wayland_event(ev);
        }
        self.drain_canvas_events_with(|s| {
            s.canvas_server.as_ref().and_then(CanvasServer::try_recv)
        });
        self.poll_data();
        self.poll_processes(Instant::now());
        std::mem::take(&mut self.redraw_needed)
    }

    fn drain_canvas_events_with(&mut self, mut try_recv: impl FnMut(&Self) -> Option<CanvasEvent>) {
        let mut framed_surfaces: Vec<SurfaceRef> = Vec::new();
        let mut canvas_events = 0usize;
        while let Some(ev) = try_recv(self) {
            let repeated = if let CanvasEvent::Frame(ref frame) = ev {
                let sref = frame.key.owner;
                if framed_surfaces.contains(&sref) {
                    true
                } else {
                    framed_surfaces.push(sref);
                    false
                }
            } else {
                false
            };
            self.handle_canvas_event(ev);
            canvas_events += 1;
            if repeated || canvas_events >= MAX_CANVAS_EVENTS_PER_PUMP {
                self.redraw_needed = true;
                (self.waker)();
                break;
            }
        }
    }

    fn send_attach_lua(&mut self, chan: u64) {
        let Some(nvim) = &self.nvim else {
            return;
        };
        match request_attach(nvim, self.lua_dir.as_deref(), chan, !self.is_remote_server) {
            Ok(id) => {
                self.pending_requests.insert(id, PendingRequest::Attach);
            }
            Err(err) => {
                tracing::error!(error = %err, "nvgui._attach gönderilemedi, düz UI'a geçiliyor");
                self.send_ui_attach();
            }
        }
    }

    fn send_ui_attach(&mut self) {
        if self.ui_attached {
            return;
        }
        let Some(nvim) = &self.nvim else {
            return;
        };
        let grid = compute_grid_size(self.output_size, self.renderer.cell_size());
        match request_ui_attach(nvim, grid) {
            Ok(id) => {
                self.pending_requests.insert(id, PendingRequest::UiAttach);
                self.attached_grid_size = grid;
                self.ui_attached = true;
            }
            Err(err) => {
                tracing::error!(error = %err, "nvim_ui_attach gönderilemedi");
                self.should_exit = true;
            }
        }
    }

    fn handle_nvim_event(&mut self, event: NvimEvent) {
        match event {
            NvimEvent::Clipboard(reply) => self.nvim_read(reply),
            NvimEvent::Transfer(data) => self.transfer_command(data),
            NvimEvent::Reply(id, res) => self.handle_rpc_reply(id, res),
            NvimEvent::Lua(_) if self.ui_only => {
                tracing::warn!("uzak Neovim'den gelen eklenti isteği yok sayıldı");
            }
            NvimEvent::Lua(lua_ev) => self.handle_lua_event(lua_ev),
            NvimEvent::Redraw(ops) => self.handle_redraw(ops),
            NvimEvent::Closed => {
                tracing::info!("neovim bağlantısı kapandı");
                if !self.should_exit
                    && let Some(detail) = self.nvim.as_mut().and_then(NvimClient::failure_report)
                {
                    crate::crash::report("nvim", &detail);
                }
                self.should_exit = true;
            }
        }
    }

    fn handle_rpc_reply(&mut self, id: RequestId, res: Result<Value, Value>) {
        let Some(pending) = self.pending_requests.remove(&id) else {
            if let Err(err) = res {
                tracing::debug!(request = ?id, error = ?err, "takipsiz RPC hatası");
            }
            return;
        };

        match pending {
            PendingRequest::ApiInfo => match res {
                Ok(val) => {
                    let chan = val
                        .as_array()
                        .and_then(|arr| arr.first())
                        .and_then(Value::as_u64);
                    if let Some(chan) = chan {
                        self.nvim_chan = Some(chan);
                        tracing::debug!(chan, "neovim kanal kimliği alındı");
                        if self.ui_only {
                            if let Some(nvim) = &self.nvim
                                && self.share_clipboard
                            {
                                install_remote_clipboard(nvim, chan);
                            }
                            self.send_ui_attach();
                        } else {
                            self.send_attach_lua(chan);
                        }
                    } else {
                        tracing::error!(value = ?val, "nvim_get_api_info beklenmedik yanıt döndü");
                        self.send_ui_attach();
                    }
                }
                Err(err) => {
                    tracing::error!(error = ?err, "nvim_get_api_info başarısız");
                    self.should_exit = true;
                }
            },
            PendingRequest::Attach => {
                match res {
                    Ok(snapshot) => {
                        self.apply_attach_snapshot(&snapshot);
                        let info = self.renderer.device().adapter_info();
                        self.reply("local c=require('nvgui.sync').get_caps() if c then c.adapter,c.backend=... end",vec![info.name.into(),format!("{:?}",info.backend).into()]);
                    }
                    Err(err) => {
                        tracing::error!(error = ?err, "require('nvgui')._attach başarısız; düz UI ile devam ediliyor");
                    }
                }
                if self.foreign_uis.is_empty() {
                    self.send_ui_attach();
                } else {
                    self.yield_to_foreign_ui();
                }
            }
            PendingRequest::UiAttach => match res {
                Ok(_) => {
                    tracing::info!("nvim_ui_attach tamamlandı");
                    self.maybe_resize_nvim_grid();
                }
                Err(err) => {
                    tracing::error!(error = ?err, "nvim_ui_attach başarısız");
                    crate::crash::report("attach", "nvim_ui_attach başarısız");
                    self.should_exit = true;
                }
            },
            PendingRequest::CloseConfirm => {
                if let Err(err) = res {
                    tracing::warn!(error = ?err, "confirm qa hatası");
                }
            }
        }
    }

    fn apply_attach_snapshot(&mut self, snapshot: &Value) {
        let Some(map) = snapshot.as_map() else {
            tracing::warn!("attach snapshot harita değil");
            return;
        };
        if let Some(uis) = map_get(map, "uis").and_then(Value::as_array) {
            let foreign: Vec<u64> = uis
                .iter()
                .filter_map(Value::as_u64)
                .filter(|c| Some(*c) != self.nvim_chan)
                .collect();
            self.foreign_uis = foreign.into_iter().collect();
        }
        if let Some(config) = map_get(map, "config")
            .and_then(Value::as_map)
            .and_then(|m| nvgui_nvim::parse_input_config(m))
        {
            self.apply_input_config(&config);
        }
        let Some(surfaces) = map_get(map, "surfaces").and_then(Value::as_array) else {
            return;
        };
        for item in surfaces {
            let Some(entry) = item.as_map() else {
                continue;
            };
            let Some(buf) = map_get(entry, "buf").and_then(as_i64).map(BufId) else {
                continue;
            };
            let Some(kind) = map_get(entry, "kind").and_then(Value::as_str) else {
                continue;
            };
            let argv = map_get(entry, "argv")
                .and_then(as_string_vec)
                .unwrap_or_default();
            let cwd = map_get(entry, "cwd")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if argv.is_empty() {
                continue;
            }
            let Some(env) = nvgui_nvim::lua::parse_env(entry) else {
                continue;
            };
            let isolated = map_get(entry, "isolated")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match kind {
                "canvas" => self.create_canvas_surface(buf, argv, cwd, env),
                "wayland" => self.spawn_wayland_surface(buf, argv, cwd, env, isolated),
                other => tracing::debug!(kind = other, "snapshot'ta bilinmeyen surface türü"),
            }
        }
    }

    fn handle_lua_event(&mut self, event: LuaEvent) {
        match event {
            LuaEvent::WinBuf { win, buf } => {
                self.pending_mappings
                    .push(PendingMapping::WinBuf { win, buf });
            }
            LuaEvent::WinClosed(win) => {
                self.pending_mappings.push(PendingMapping::WinClosed(win));
            }
            LuaEvent::BufWiped(buf) => self.handle_buf_wiped(buf),
            LuaEvent::UiEnter { chan } => {
                if Some(chan) != self.nvim_chan {
                    self.foreign_uis.insert(chan);
                    self.yield_to_foreign_ui();
                }
            }
            LuaEvent::UiLeave { chan } => {
                if self.foreign_uis.remove(&chan) && self.foreign_uis.is_empty() {
                    self.reclaim_ui();
                }
            }
            LuaEvent::Replaced => {
                tracing::info!("başka bir nvgui bağlandı, bu pencere kapanıyor");
                if let Some(nvim) = &self.nvim {
                    let _ = nvim.notify("nvim_ui_detach", Vec::new());
                }
                self.ui_attached = false;
                self.should_exit = true;
            }
            LuaEvent::SpawnWayland {
                buf,
                argv,
                cwd,
                env,
                isolated,
            } => {
                self.spawn_wayland_surface(buf, argv, cwd, env, isolated);
            }
            LuaEvent::CreateCanvas {
                buf,
                argv,
                cwd,
                env,
            } => {
                self.create_canvas_surface(buf, argv, cwd, env);
            }
            LuaEvent::Restart {
                buf,
                argv,
                cwd,
                env,
                isolated,
            } => {
                let Some(old) = self.table.surface_for_buf(buf) else {
                    return;
                };
                let Some(kind) = self.table.entry(old.id).map(|e| e.kind) else {
                    return;
                };
                self.stop_surface(old, true);
                if self.table.entry(old.id).is_some_and(|e| {
                    matches!(
                        e.state,
                        SurfaceState::Ready | SurfaceState::Initializing | SurfaceState::Suspended
                    )
                }) {
                    let _ = self.table.transition(old, SurfaceState::Disconnected);
                }
                let Ok(sref) = self.table.restart(old.id) else {
                    return;
                };
                match kind {
                    SurfaceKind::Canvas => self.start_canvas(sref, buf, argv, cwd, env),
                    SurfaceKind::Wayland => self.start_wayland(sref, buf, argv, cwd, env, isolated),
                }
                self.sync_surfaces();
                self.mark_scene_dirty_or_rebuild();
            }
            LuaEvent::Log { buf, request } => {
                self.reply(
                    "require('nvgui.manager').on_log(...)",
                    vec![request.into(), buf.0.into(), self.reports.text(buf).into()],
                );
            }
            LuaEvent::Stats { request, active } => {
                if active {
                    let data = self
                        .reports
                        .response(request, &self.table, &self.published_grids);
                    self.reply("require('nvgui.stats').update(...)", vec![data]);
                } else {
                    self.reports.stats = None;
                }
            }
            LuaEvent::Fullscreen(on) => self.fullscreen_request = Some(on),
            LuaEvent::Font { family, size } => self.apply_font(&family, size),
            LuaEvent::FontZoom(delta) => {
                let size = if delta == 0.0 {
                    self.base_font_size
                } else {
                    self.font_size + delta
                };
                self.font_size = size.clamp(6.0, 72.0);
                self.refresh_font();
            }
            LuaEvent::CanvasPointer { buf, drag, sample } => {
                if let Some(owner) = self.table.surface_for_buf(buf)
                    && let Some(meta) = self.canvas_meta.get_mut(&owner)
                {
                    meta.pointer_drag = Some(drag);
                    if !drag {
                        meta.pointer_local = None;
                    }
                    if let Some(action) = sample {
                        let pos = self.canvas_position(owner);
                        self.send_pointer_action(owner, &action, pos);
                    }
                }
            }
            LuaEvent::CanvasDrag { buf, enabled } => {
                if let Some(surface) = self.table.surface_for_buf(buf)
                    && let Some(meta) = self.canvas_meta.get_mut(&surface)
                {
                    meta.drag = enabled;
                    meta.pointer = None;
                }
            }
            LuaEvent::CanvasMessage { buf, data } => self.handle_lua_canvas_message(buf, data),
            LuaEvent::Viewport {
                win,
                scroll_x,
                scroll_y,
                zoom,
                keep_center,
            } => {
                let scroll = Point {
                    x: scroll_x,
                    y: scroll_y,
                };
                self.handle_lua_viewport(win, ViewportState::new(scroll, zoom), keep_center);
            }
            LuaEvent::Focus { buf } => self.handle_lua_focus(buf),
            LuaEvent::MoveSurface { from, to } => self.move_surface(from, to),
            LuaEvent::UncoverSurface { buf } => {
                if let Some(sref) = self.table.surface_for_buf(buf)
                    && let Some(cover) = self.covers.get_mut(&sref)
                {
                    cover.done = true;
                    self.lift_cover(sref);
                }
            }
            LuaEvent::Embed {
                app,
                id,
                source,
                rows,
                cols,
            } => {
                if self.embeds.set(app, id, EmbedSpec { source, rows, cols }) {
                    if !self.in_redraw_batch {
                        self.sync_surfaces();
                    }
                    self.mark_scene_dirty_or_rebuild();
                }
            }
            LuaEvent::EmbedRemove { app, id } => {
                if self.embeds.remove(app, id) {
                    if !self.in_redraw_batch {
                        self.sync_surfaces();
                    }
                    self.mark_scene_dirty_or_rebuild();
                }
            }
            LuaEvent::Config(config) => self.apply_input_config(&config),
        }
    }

    fn apply_input_config(&mut self, config: &InputConfig) {
        self.ime = config.ime;
        let global = config.global_keys.iter().filter_map(|notation| {
            let mut seq = parse_sequence(notation)?;
            (seq.len() == 1).then(|| seq.remove(0))
        });
        self.router.set_global_keys(global.collect());
        self.router.set_click_to_focus(config.click_to_focus);
        let mut escapes = Vec::new();
        for notation in &config.escape {
            match parse_sequence(notation) {
                Some(seq) => escapes.push(seq),
                None => tracing::warn!(notation, "tanınmayan kaçış tuşu yok sayıldı"),
            }
        }
        if escapes.is_empty() {
            // Klavyeyle çıkış yolu hep kalsın.
            escapes = default_sequences();
        }
        self.router
            .set_escapes(escapes, Duration::from_millis(config.escape_timeout_ms));
    }

    /// Bir terminal UI'ı bağlandı. Multigrid bilmeyen UI ile birlikte durulamadığı için
    /// grafik UI ayrılır; RPC bağlantısı ve uygulamalar yaşar.
    fn yield_to_foreign_ui(&mut self) {
        tracing::info!(uis = ?self.foreign_uis, "oturumu terminal devraldı");
        // Basılı tuş ve sürükleme takılı kalmasın: bırakma olayı artık bize gelmeyecek.
        let mut routes = self.router.handle(&PlatformEvent::Focus(false), None);
        routes.extend(self.router.set_mode(InputMode::Neovim));
        self.apply_routes(routes);
        self.canvas_drag_win = None;
        if self.ui_attached {
            self.ui_attached = false;
            if let Some(nvim) = &self.nvim {
                let _ = nvim.notify("nvim_ui_detach", Vec::new());
            }
        }
        self.show_foreign_ui_notice();
    }

    fn reclaim_ui(&mut self) {
        tracing::info!("terminal ayrıldı, grafik arayüz geri bağlanıyor");
        // Yeni bağlanan UI'a nvim bütün grid'leri baştan yollar; ayrıyken kapananlar kalmasın.
        self.pending_grids = Grids::default();
        self.grids_dirty_since_flush = false;
        self.in_redraw_batch = false;
        self.last_mouse_cell = None;
        self.nvim_drag_button = None;
        self.send_ui_attach();
    }

    fn show_foreign_ui_notice(&mut self) {
        let (cols, rows) = compute_grid_size(self.output_size, self.renderer.cell_size());
        let grid = GridId(1);
        let mut grids = Grids {
            colors: self.pending_grids.colors,
            title: self.nvim_title.clone(),
            ..Grids::default()
        };
        grids.apply(&UiOp::GridResize {
            grid,
            width: cols,
            height: rows,
        });
        let lines = [
            "Oturum şu an bir terminalde açık.",
            "Buraya dönmek için terminalde :detach yazın. Uygulamalar çalışmaya devam ediyor.",
        ];
        let top = rows.saturating_sub(lines.len() as u32) / 2;
        for (i, line) in lines.iter().enumerate() {
            let len = (line.chars().count() as u32).min(cols);
            grids.apply(&UiOp::GridLine {
                grid,
                row: top + i as u32,
                col: (cols - len) / 2,
                cells: line
                    .chars()
                    .take(len as usize)
                    .map(|c| Cell {
                        text: c.to_string(),
                        hl: 0,
                        repeat: 1,
                    })
                    .collect(),
            });
        }
        grids.cursor.busy = true;
        self.published_grids = grids;
        self.sync_surfaces();
        self.rebuild_scene();
        self.redraw_needed = true;
    }

    fn handle_redraw(&mut self, ops: Vec<UiOp>) {
        if !self.foreign_uis.is_empty() {
            return;
        }
        for op in ops {
            match op {
                UiOp::Flush => self.handle_flush(),
                UiOp::SetTitle(title) => {
                    self.nvim_title = title;
                    self.update_title();
                    self.pending_grids
                        .apply(&UiOp::SetTitle(self.nvim_title.clone()));
                    self.grids_dirty_since_flush = true;
                }
                UiOp::ModeChange { name, index } => {
                    tracing::debug!(mode = %name, index, "nvim mod değişti");
                    self.pending_grids.apply(&UiOp::ModeChange { name, index });
                    self.grids_dirty_since_flush = true;
                    self.in_redraw_batch = true;
                }
                other => {
                    self.pending_grids.apply(&other);
                    self.grids_dirty_since_flush = true;
                    self.in_redraw_batch = true;
                }
            }
        }
    }

    fn handle_flush(&mut self) {
        let mappings_changed = !self.pending_mappings.is_empty();
        for mapping in self.pending_mappings.drain(..) {
            match mapping {
                PendingMapping::WinBuf { win, buf } => {
                    self.table.set_win_buf(win, buf);
                }
                PendingMapping::WinClosed(win) => {
                    self.table.win_closed(win);
                    self.producer_viewports.remove(&win);
                }
            }
        }

        if self.grids_dirty_since_flush {
            self.published_grids.clone_from(&self.pending_grids);
            self.grids_dirty_since_flush = false;
            self.scene_dirty = true;
        }
        self.in_redraw_batch = false;

        if let Some(grid_id) = self.published_grids.cursor.grid
            && let Some(placement) = self.published_grids.placements.get(&grid_id)
            && let Some(win) = placement.win
        {
            self.table.focus_window(win);
        }

        if mappings_changed || self.scene_dirty {
            self.sync_surfaces();
            self.rebuild_scene();
            self.scene_dirty = false;
            self.redraw_needed = true;
        }
    }

    fn create_canvas_surface(
        &mut self,
        buf: BufId,
        argv: Vec<String>,
        cwd: String,
        env: Environment,
    ) {
        if self.table.surface_for_buf(buf).is_some() {
            return;
        }
        let sref = self.table.allocate(SurfaceKind::Canvas, buf);
        self.start_canvas(sref, buf, argv, cwd, env);
    }

    fn start_canvas(
        &mut self,
        sref: SurfaceRef,
        buf: BufId,
        argv: Vec<String>,
        cwd: String,
        env: Environment,
    ) {
        self.reports.begin(buf, &env);
        self.router.set_surface_kind(sref.id, SurfaceKind::Canvas);
        let socket_path = match self.canvas_server.as_ref() {
            Some(srv) => match srv.open(sref) {
                Ok(path) => path,
                Err(err) => {
                    let msg = format!("canvas soketi açılamadı: {err}");
                    self.fail_canvas_surface(sref, buf, msg);
                    return;
                }
            },
            None => return,
        };

        let proc = match CanvasProcess::spawn(sref, &argv, &cwd, &socket_path, &env) {
            Ok(p) => p,
            Err(err) => {
                if let Some(srv) = &self.canvas_server {
                    let _ = srv.send(sref, CanvasCmd::Close);
                }
                self.fail_canvas_surface(sref, buf, err);
                return;
            }
        };

        self.reports
            .started(buf, proc.pid(), proc.output.log.clone());
        self.notify_lua_state(buf, "Initializing", Value::Map(vec![]));
        self.canvas_meta.insert(
            sref,
            CanvasMeta {
                pointer_drag: None,
                pointer_local: None,
                drag: false,
                pointer: None,
                press_sent: false,
                buf,
                proc: Some(proc),
                connected: false,
                visible: false,
                content_size: None,
                buf_size: None,
                last_sent_size: None,
                last_sent_scale: None,
                last_sent_vp: None,
                last_sent_visible: None,
            },
        );
        self.init_poll_at = Some(Instant::now() + INIT_POLL_INTERVAL);
        tracing::info!(?buf, ?sref, "canvas üreticisi başlatıldı");
    }

    fn fail_canvas_surface(&mut self, sref: SurfaceRef, buf: BufId, msg: String) {
        tracing::warn!(?buf, ?sref, error = %msg, "canvas surface başarısız");
        let _ = self
            .table
            .transition(sref, SurfaceState::Failed(msg.clone()));
        if let Some(mut meta) = self.canvas_meta.remove(&sref)
            && let Some(mut proc) = meta.proc.take()
        {
            proc.begin_graceful_stop(Instant::now());
            self.closing_producers.push(proc);
        }
        if let Some(srv) = &self.canvas_server {
            let _ = srv.send(sref, CanvasCmd::Close);
        }
        self.release_surface_resources(sref);
        self.notify_lua_state(
            buf,
            "Failed",
            Value::Map(vec![(Value::from("error"), Value::from(msg))]),
        );
        self.mark_scene_dirty_or_rebuild();
    }

    fn spawn_wayland_surface(
        &mut self,
        buf: BufId,
        argv: Vec<String>,
        cwd: String,
        env: Environment,
        isolated: bool,
    ) {
        let still = self.table.surface_for_buf(buf);
        // Donuk karenin sahibi süreç yoktur; yeni süreç hazır olana dek kare durur.
        if still.is_some_and(|s| !self.stills.contains(&s)) {
            return;
        }
        let sref = self.table.allocate(SurfaceKind::Wayland, buf);
        if let Some(still) = still {
            self.stills.remove(&still);
            self.cover_with(sref, Some(still));
        }
        self.start_wayland(sref, buf, argv, cwd, env, isolated);
    }

    fn start_wayland(
        &mut self,
        sref: SurfaceRef,
        buf: BufId,
        argv: Vec<String>,
        cwd: String,
        env: Environment,
        isolated: bool,
    ) {
        self.reports.begin(buf, &env);
        self.router.set_surface_kind(sref.id, SurfaceKind::Wayland);
        let Some((program, rest)) = argv.split_first() else {
            tracing::warn!(?buf, "boş wayland argv");
            return;
        };
        let resolved_prog = crate::canvas::resolve_program(program)
            .to_string_lossy()
            .into_owned();
        let mut resolved_argv = Vec::with_capacity(argv.len());
        resolved_argv.push(resolved_prog);
        resolved_argv.extend_from_slice(rest);

        let spawn_size = self
            .sizing_window_size(sref.id)
            .or_else(|| self.initial_embed_size(buf))
            .unwrap_or(self.output_size);
        let spawn_size = Size {
            width: spawn_size.width.max(1),
            height: spawn_size.height.max(1),
        };

        if let Some(wl) = &self.wayland {
            // Yalıtım, istemci sokete bağlanıp seçim görmeden önce compositor'a ulaşmalı.
            if isolated {
                #[cfg(test)]
                self.wayland_cmds_for_test.push(WaylandCmd::Isolate(sref));
                wl.send(WaylandCmd::Isolate(sref));
            }
            let cmd = WaylandCmd::Spawn(
                sref,
                SpawnSpec {
                    argv: resolved_argv,
                    cwd,
                    env: env.0,
                    size: spawn_size,
                },
            );
            #[cfg(test)]
            self.wayland_cmds_for_test.push(cmd.clone());
            wl.send(cmd);
        }

        self.wayland_meta.insert(
            sref,
            WaylandMeta {
                buf,
                visible: false,
                mapped: false,
                has_frame: false,
                buf_size: None,
                last_sent_size: Some(spawn_size),
                last_sent_visible: None,
            },
        );
        if !self.wayland.as_ref().is_some_and(WaylandHandle::is_alive) {
            // Komut ölü thread'e gider ve yanıt gelmez; surface "Initializing"de asılı kalmasın.
            self.handle_wayland_event(WaylandEvent::Failed(
                sref,
                "gömülü compositor çalışmıyor; nvgui'yi yeniden başlatın".to_owned(),
            ));
            return;
        }
        tracing::info!(?buf, ?sref, ?spawn_size, "wayland surface başlatıldı");
    }

    fn handle_buf_wiped(&mut self, buf: BufId) {
        self.pending_mappings.retain(|m| match m {
            PendingMapping::WinBuf { buf: b, .. } => *b != buf,
            PendingMapping::WinClosed(_) => true,
        });

        let wins_for_buf: Vec<WinId> = self
            .producer_viewports
            .keys()
            .copied()
            .filter(|w| self.table.buf_for_win(*w) == Some(buf))
            .collect();
        for w in wins_for_buf {
            self.producer_viewports.remove(&w);
        }

        let embeds_changed = self.embeds.buf_wiped(buf);
        let Some(sref) = self.table.buf_wiped(buf) else {
            if embeds_changed {
                self.sync_surfaces();
                self.mark_scene_dirty_or_rebuild();
            }
            return;
        };

        self.reports.close(buf);
        self.stop_surface(sref, false);
        self.notify_lua_state(buf, "Closing", Value::Map(Vec::new()));
        if embeds_changed {
            self.sync_surfaces();
        }
        self.mark_scene_dirty_or_rebuild();
    }

    fn stop_surface(&mut self, sref: SurfaceRef, terminate: bool) {
        self.release_surface_resources(sref);

        if let Some(mut meta) = self.canvas_meta.remove(&sref) {
            if let Some(srv) = &self.canvas_server {
                let _ = srv.send(sref, CanvasCmd::Close);
            }
            if let Some(mut proc) = meta.proc.take() {
                proc.begin_graceful_stop(Instant::now());
                self.closing_producers.push(proc);
            }
        }
        let mut idx = 0;
        while idx < self.pending_disconnects.len() {
            if self.pending_disconnects[idx].sref == sref {
                let mut pd = self.pending_disconnects.swap_remove(idx);
                pd.proc.begin_graceful_stop(Instant::now());
                self.closing_producers.push(pd.proc);
            } else {
                idx += 1;
            }
        }
        if self.wayland_meta.remove(&sref).is_some()
            && let Some(wl) = &self.wayland
        {
            let cmd = if terminate {
                WaylandCmd::Terminate(sref)
            } else {
                WaylandCmd::Close(sref)
            };
            #[cfg(test)]
            self.stop_wayland_cmds_for_test.push(cmd.clone());
            wl.send(cmd);
        }
    }

    /// Uygulamayı başka buffer'a taşır; eskisi son karesiyle donuk kalır.
    fn move_surface(&mut self, from: BufId, to: BufId) {
        let Some(sref) = self.table.surface_for_buf(from) else {
            return;
        };
        let target_alive = self.table.surface_for_buf(to).is_some_and(|s| {
            self.wayland_meta.contains_key(&s) || self.canvas_meta.contains_key(&s)
        });
        if !self.wayland_meta.contains_key(&sref) || target_alive {
            tracing::warn!(?from, ?to, "surface taşınamadı");
            return;
        }
        let Some((still, replaced)) = self.table.move_surface(sref, to) else {
            return;
        };
        let routes = self.router.remove_surface(sref.id);
        self.apply_routes(routes);
        // Kapağı kalkmadan taşınan uygulamanın gölge kareleri kimseye ait değildir.
        if let Some(old) = self.covers.remove(&sref) {
            self.drop_images(old.shadow);
        }
        self.rekey_images(sref, still);
        self.stills.insert(still);
        if let Some(replaced) = replaced {
            self.stills.remove(&replaced);
        }
        self.cover_with(sref, replaced);
        // Boyut değişmezse uygulama yerleşimini yeniden bildirmez.
        if let Some(parts) = self.parts.get(&still.id).cloned()
            && let Some(cover) = self.covers.get(&sref)
        {
            self.parts.insert(cover.shadow.id, parts);
        }
        self.reports.move_to(from, to);
        if let Some(meta) = self.wayland_meta.get_mut(&sref) {
            meta.buf = to;
        }
        self.sync_surfaces();
        self.mark_scene_dirty_or_rebuild();
    }

    /// `sref` hazır olana dek yerinde `image`in görüntüsü durur.
    fn cover_with(&mut self, sref: SurfaceRef, image: Option<SurfaceRef>) {
        if let Some(image) = image {
            self.rekey_images(image, sref);
        }
        let shadow = self.table.reserve();
        self.covers.insert(
            sref,
            Cover {
                shadow,
                done: false,
            },
        );
    }

    /// Yeni sahibin ilk karesi geldiyse eski donuk kareyi onunla değiştirir.
    fn lift_cover(&mut self, sref: SurfaceRef) {
        let Some(shadow) = self.covers.get(&sref).filter(|c| c.done).map(|c| c.shadow) else {
            return;
        };
        let root = ImageKey {
            owner: shadow,
            part: PartId(0),
        };
        if !self.image_sizes.contains_key(&root) || !self.parts.contains_key(&shadow.id) {
            return;
        }
        self.covers.remove(&sref);
        self.rekey_images(shadow, sref);
        self.mark_scene_dirty_or_rebuild();
    }

    fn rekey_images(&mut self, from: SurfaceRef, to: SurfaceRef) {
        self.drop_images(to);
        self.renderer.rekey(from, to);
        let moved: Vec<_> = self
            .image_sizes
            .extract_if(|key, _| key.owner == from)
            .collect();
        self.image_sizes.extend(
            moved
                .into_iter()
                .map(|(key, size)| (ImageKey { owner: to, ..key }, size)),
        );
        if let Some(parts) = self.parts.remove(&from.id) {
            self.parts.insert(to.id, parts);
        }
    }

    fn drop_images(&mut self, sref: SurfaceRef) {
        self.renderer.release(sref);
        self.image_sizes.retain(|k, _| k.owner != sref);
        self.parts.remove(&sref.id);
    }

    fn release_surface_resources(&mut self, sref: SurfaceRef) {
        if self.private_target() == Some(sref) {
            self.clear_private();
        }
        self.stills.remove(&sref);
        self.drop_images(sref);
        if let Some(cover) = self.covers.remove(&sref) {
            self.drop_images(cover.shadow);
        }
        let routes = self.router.remove_surface(sref.id);
        self.apply_routes(routes);
    }

    fn handle_canvas_event(&mut self, event: CanvasEvent) {
        match event {
            CanvasEvent::Connected(sref) => {
                if !self.table.is_current(sref) {
                    return;
                }
                let Some(buf) = self.canvas_meta.get(&sref).map(|m| m.buf) else {
                    return;
                };
                let embed_sync = (!self.embeds.is_empty())
                    .then(|| self.collect_embed_sync().remove(&buf))
                    .flatten();
                let vis = !self
                    .table
                    .visible_windows(sref.id, &self.published_grids)
                    .is_empty()
                    || embed_sync.as_ref().is_some_and(|e| e.visible);
                let Some(meta) = self.canvas_meta.get_mut(&sref) else {
                    return;
                };
                meta.connected = true;
                meta.visible = vis;
                if self
                    .canvas_server
                    .as_ref()
                    .is_some_and(|s| s.wants_input(sref))
                {
                    self.router.set_canvas_input(sref.id);
                }
                let sizing_win = self.table.sizing_window(sref.id);
                let size = sizing_win
                    .and_then(|w| self.window_pixel_size(w))
                    .or_else(|| {
                        embed_sync.and_then(|e| e.size).or_else(|| {
                            self.embeds
                                .max_size_for_source(buf, self.renderer.cell_size())
                        })
                    })
                    .unwrap_or(self.output_size);
                let scale = self.output_scale;
                let vp = sizing_win
                    .map(|w| self.logical_viewport(sref, w))
                    .unwrap_or_default();
                let ipc_vp = IpcViewport {
                    scroll_x: vp.scroll.x,
                    scroll_y: vp.scroll.y,
                    zoom: vp.zoom,
                    size,
                };
                if let Some(srv) = &self.canvas_server {
                    let _ = srv.send(sref, CanvasCmd::Resized { size, scale });
                    let _ = srv.send(sref, CanvasCmd::Visible(vis));
                    let _ = srv.send(sref, CanvasCmd::Viewport(ipc_vp));
                }
                if let Some(meta) = self.canvas_meta.get_mut(&sref) {
                    meta.last_sent_size = Some(size);
                    meta.last_sent_scale = Some(scale);
                    meta.last_sent_visible = Some(vis);
                    meta.last_sent_vp = Some(ipc_vp);
                }
                self.sync_canvas_focus();
                tracing::debug!(?sref, ?size, vis, "canvas üreticisi bağlandı");
            }
            CanvasEvent::Frame(frame) => {
                let sref = frame.key.owner;
                if !self.table.is_current(sref) || !self.canvas_meta.contains_key(&sref) {
                    return;
                }
                let Some(buf) = self.table.buf_for_surface(sref.id) else {
                    return;
                };
                if let Err(err) = self.renderer.upload(&frame) {
                    if matches!(err, GpuError::DeviceLost) {
                        tracing::error!("GPU aygıtı kayboldu");
                        crate::crash::report("gpu", "GPU aygıtı kayboldu");
                        self.device_lost = true;
                        return;
                    }
                    self.fail_canvas_surface(sref, buf, err.to_string());
                    return;
                }
                let frame_size = Size {
                    width: frame.layout.width,
                    height: frame.layout.height,
                };
                if let Some(stats) = &mut self.reports.stats {
                    stats.surface(sref);
                }
                self.image_sizes.insert(frame.key, frame_size);
                let visible = if let Some(meta) = self.canvas_meta.get_mut(&sref) {
                    meta.buf_size = Some(frame_size);
                    meta.visible
                } else {
                    return;
                };
                let is_init = self
                    .table
                    .entry(sref.id)
                    .is_some_and(|e| e.state == SurfaceState::Initializing);
                if is_init {
                    let _ = self.table.transition(sref, SurfaceState::Ready);
                    self.notify_lua_state(buf, "Ready", size_info_value(Some(frame_size)));
                    if !visible {
                        let _ = self.table.transition(sref, SurfaceState::Suspended);
                        self.notify_lua_state(buf, "Suspended", Value::Map(Vec::new()));
                    }
                }
                self.mark_scene_dirty_or_rebuild();
            }
            CanvasEvent::ContentSize(sref, content_size) => {
                if !self.table.is_current(sref) {
                    return;
                }
                let Some(meta) = self.canvas_meta.get_mut(&sref) else {
                    return;
                };
                let buf = meta.buf;
                meta.content_size = Some(content_size);

                let wins: Vec<WinId> = self
                    .table
                    .visible_windows(sref.id, &self.published_grids)
                    .into_iter()
                    .map(|(_, w)| w)
                    .collect();
                for win in wins {
                    let existing = self
                        .producer_viewports
                        .get(&win)
                        .copied()
                        .unwrap_or_else(|| self.table.viewport(win));
                    self.table.set_viewport(win, ViewportState::default());
                    self.apply_viewport(win, buf, sref, existing, true);
                }
                self.mark_scene_dirty_or_rebuild();
            }
            CanvasEvent::Message(sref, data) => {
                if !self.table.is_current(sref) {
                    return;
                }
                let Some(buf) = self.table.buf_for_surface(sref.id) else {
                    return;
                };
                if let Some(nvim) = &self.nvim {
                    let args = vec![
                        Value::from(LUA_ON_MESSAGE_SCRIPT),
                        Value::Array(vec![Value::from(buf.0), Value::Binary(data)]),
                    ];
                    if let Err(err) = nvim.notify("nvim_exec_lua", args) {
                        tracing::warn!(?buf, error = %err, "_on_message gönderilemedi");
                    }
                }
            }
            CanvasEvent::Disconnected(sref) => {
                self.finish_canvas_surface(sref, None);
            }
            CanvasEvent::Failed(sref, reason) => {
                self.finish_canvas_surface(sref, Some(reason));
            }
        }
    }

    fn finish_canvas_surface(&mut self, sref: SurfaceRef, error: Option<String>) {
        if !self.table.is_current(sref) {
            return;
        }
        let Some(mut meta) = self.canvas_meta.remove(&sref) else {
            return;
        };
        let buf = meta.buf;
        if let Some(srv) = &self.canvas_server {
            let _ = srv.send(sref, CanvasCmd::Close);
        }
        self.release_surface_resources(sref);

        match error {
            Some(msg) => {
                if let Some(mut proc) = meta.proc.take()
                    && proc.try_reap().is_none()
                {
                    proc.stop_at(Instant::now() + EXIT_CODE_GRACE);
                    self.closing_producers.push(proc);
                }
                let _ = self
                    .table
                    .transition(sref, SurfaceState::Failed(msg.clone()));
                self.notify_lua_state(
                    buf,
                    "Failed",
                    Value::Map(vec![(Value::from("error"), Value::from(msg))]),
                );
            }
            None => {
                let _ = self.table.transition(sref, SurfaceState::Disconnected);
                match meta.proc.take() {
                    Some(mut proc) => match proc.try_reap() {
                        Some(code) => {
                            self.notify_lua_state(
                                buf,
                                "Disconnected",
                                disconnected_info_value(code),
                            );
                        }
                        None => {
                            // Soket süreçten biraz önce kapandı; çıkış kodunu bloklamadan bekle.
                            let now = Instant::now();
                            let deadline = now + EXIT_CODE_GRACE;
                            self.pending_disconnects.push(PendingDisconnect {
                                sref,
                                buf,
                                proc,
                                deadline,
                                next_poll: (now + EXIT_CODE_POLL_INTERVAL).min(deadline),
                            });
                        }
                    },
                    None => {
                        self.notify_lua_state(buf, "Disconnected", disconnected_info_value(None));
                    }
                }
            }
        }
        self.mark_scene_dirty_or_rebuild();
    }

    fn handle_wayland_event(&mut self, event: WaylandEvent) {
        match event {
            WaylandEvent::Started(sref, pid, log) => {
                if let Some(meta) = self.wayland_meta.get(&sref) {
                    let buf = meta.buf;
                    self.reports.started(buf, pid, log);
                    self.notify_lua_state(
                        buf,
                        "Initializing",
                        size_info_value(meta.last_sent_size),
                    );
                }
            }
            WaylandEvent::Data(d) => self.embedded_data(d),
            WaylandEvent::DropRead(fd) => self.drop_read(fd),
            WaylandEvent::AppId(sr, id) => {
                if let Some(meta) = self.wayland_meta.get(&sr) {
                    self.lua_data("app_id", vec![meta.buf.0.into(), id.into()])
                }
            }
            WaylandEvent::Fullscreen(sr, on) => {
                if let Some(meta) = self.wayland_meta.get(&sr) {
                    self.lua_data("zoom", vec![meta.buf.0.into(), on.into()])
                }
            }
            WaylandEvent::Mapped(sref) => {
                if !self.table.is_current(sref) {
                    return;
                }
                let Some(meta) = self.wayland_meta.get_mut(&sref) else {
                    return;
                };
                meta.mapped = true;
                let buf = meta.buf;
                let visible = meta.visible;
                let size = meta.buf_size;
                let is_init = self
                    .table
                    .entry(sref.id)
                    .is_some_and(|e| e.state == SurfaceState::Initializing);
                if is_init && visible {
                    let _ = self.table.transition(sref, SurfaceState::Ready);
                    self.notify_lua_state(buf, "Ready", size_info_value(size));
                }
                // Spawn sırasında focus erken geldiyse compositor find_part_surface None
                // döndürmüş olur; yüzey map edilir edilmez odağı tekrar gönder.
                if self.router.mode() == InputMode::Passthrough
                    && let Some(focus) = self.router.keyboard_focus()
                    && focus.owner == sref
                    && let Some(wl) = &self.wayland
                {
                    wl.send(WaylandCmd::KeyboardFocus(Some(focus)));
                }
                if visible && let Some(wl) = &self.wayland {
                    wl.send(WaylandCmd::FrameTick);
                    self.last_frame_tick = Instant::now();
                }
            }
            WaylandEvent::Layout(sref, part_rects) => {
                if !self.table.is_current(sref) || !self.wayland_meta.contains_key(&sref) {
                    return;
                }
                let shown = self.covers.get(&sref).map_or(sref, |c| c.shadow);
                self.parts.insert(shown.id, part_rects);
                self.lift_cover(sref);
                self.mark_scene_dirty_or_rebuild();
            }
            mut frame @ (WaylandEvent::Frame(_) | WaylandEvent::Dmabuf(_)) => {
                let (key, layout) = match &frame {
                    WaylandEvent::Frame(f) => (f.key, f.layout),
                    WaylandEvent::Dmabuf(f) => (f.key, f.image.layout),
                    _ => return,
                };
                let sref = key.owner;
                if !self.table.is_current(sref) || !self.wayland_meta.contains_key(&sref) {
                    return;
                }
                let Some(buf) = self.table.buf_for_surface(sref.id) else {
                    return;
                };
                let mut image_key = key;
                if let Some(cover) = self.covers.get(&sref) {
                    image_key.owner = cover.shadow;
                    match &mut frame {
                        WaylandEvent::Frame(f) => f.key = image_key,
                        WaylandEvent::Dmabuf(f) => f.key = image_key,
                        _ => return,
                    }
                }
                let uploaded = match &frame {
                    WaylandEvent::Frame(f) => self.renderer.upload(f),
                    WaylandEvent::Dmabuf(f) => self.renderer.upload_dmabuf(f),
                    _ => return,
                };
                if let Err(err) = uploaded {
                    if matches!(err, GpuError::DeviceLost) {
                        tracing::error!("GPU aygıtı kayboldu");
                        crate::crash::report("gpu", "GPU aygıtı kayboldu");
                        self.device_lost = true;
                        return;
                    }
                    tracing::warn!(?buf, ?sref, error = %err, "wayland frame yüklenemedi");
                    self.wayland_meta.remove(&sref);
                    if let Some(wl) = &self.wayland {
                        wl.send(WaylandCmd::Close(sref));
                    }
                    self.release_surface_resources(sref);
                    let _ = self
                        .table
                        .transition(sref, SurfaceState::Failed(err.to_string()));
                    self.notify_lua_state(
                        buf,
                        "Failed",
                        Value::Map(vec![(Value::from("error"), Value::from(err.to_string()))]),
                    );
                    self.mark_scene_dirty_or_rebuild();
                    return;
                }
                let size = Size {
                    width: layout.width,
                    height: layout.height,
                };
                if key.part == PartId(0)
                    && let Some(stats) = &mut self.reports.stats
                {
                    stats.surface(sref);
                }
                self.image_sizes.insert(image_key, size);
                self.lift_cover(sref);
                let visible = if let Some(meta) = self.wayland_meta.get_mut(&sref) {
                    meta.has_frame = true;
                    if key.part == PartId(0) {
                        meta.buf_size = Some(size);
                    }
                    meta.visible
                } else {
                    return;
                };
                let is_init = self
                    .table
                    .entry(sref.id)
                    .is_some_and(|e| e.state == SurfaceState::Initializing);
                if is_init {
                    let _ = self.table.transition(sref, SurfaceState::Ready);
                    self.notify_lua_state(buf, "Ready", size_info_value(Some(size)));
                    if !visible {
                        let _ = self.table.transition(sref, SurfaceState::Suspended);
                        self.notify_lua_state(buf, "Suspended", Value::Map(Vec::new()));
                    }
                }
                self.mark_scene_dirty_or_rebuild();
            }
            WaylandEvent::Title(sref, _) => {
                if !self.table.is_current(sref) {
                    return;
                }
                tracing::debug!(?sref, "wayland başlık değişti");
            }
            WaylandEvent::Cursor(name) => self.cursor_update = Some(name),
            WaylandEvent::Exited { surface, code } => {
                if !self.table.is_current(surface) {
                    return;
                }
                let Some(meta) = self.wayland_meta.remove(&surface) else {
                    return;
                };
                self.release_surface_resources(surface);
                let _ = self.table.transition(surface, SurfaceState::Disconnected);
                let mut fields = vec![(Value::from("exited"), Value::from(true))];
                if let Some(code) = code {
                    fields.push((Value::from("code"), Value::from(code)));
                }
                self.notify_lua_state(meta.buf, "Disconnected", Value::Map(fields));
                self.mark_scene_dirty_or_rebuild();
            }
            WaylandEvent::Failed(surface, err) => {
                if !self.table.is_current(surface) {
                    return;
                }
                let Some(meta) = self.wayland_meta.remove(&surface) else {
                    return;
                };
                if let Some(wl) = &self.wayland {
                    wl.send(WaylandCmd::Close(surface));
                }
                self.release_surface_resources(surface);
                let _ = self
                    .table
                    .transition(surface, SurfaceState::Failed(err.clone()));
                self.notify_lua_state(
                    meta.buf,
                    "Failed",
                    Value::Map(vec![(Value::from("error"), Value::from(err))]),
                );
                self.mark_scene_dirty_or_rebuild();
            }
        }
    }

    fn handle_lua_canvas_message(&mut self, buf: BufId, data: Vec<u8>) {
        let Some(sref) = self.table.surface_for_buf(buf) else {
            return;
        };
        if !self.canvas_meta.contains_key(&sref) {
            return;
        }
        if let Some(srv) = &self.canvas_server
            && let Err(err) = srv.send(sref, CanvasCmd::Message(data))
        {
            tracing::warn!(?buf, ?sref, error = %err, "canvas mesajı gönderilemedi");
        }
    }

    fn handle_lua_viewport(&mut self, win: WinId, mut vp: ViewportState, keep_center: bool) {
        let buf = self.table.buf_for_win(win).or_else(|| {
            self.pending_mappings.iter().rev().find_map(|m| match m {
                PendingMapping::WinBuf { win: w, buf } if *w == win => Some(*buf),
                _ => None,
            })
        });
        let Some(buf) = buf else {
            return;
        };
        let Some(sref) = self.table.surface_for_buf(buf) else {
            return;
        };
        if !self.canvas_meta.contains_key(&sref) {
            return;
        }
        if keep_center {
            vp.scroll = self.centered_scroll(sref, win, vp.zoom);
        }
        self.apply_viewport(win, buf, sref, vp, false);
        if keep_center {
            let now = self.logical_viewport(sref, win);
            self.notify_lua_viewport(win, now.scroll.x, now.scroll.y, now.zoom);
        }
        self.mark_scene_dirty_or_rebuild();
    }

    /// Yeni zoom'da görünen bölgenin ortasını yerinde tutan kaydırma.
    fn centered_scroll(&mut self, sref: SurfaceRef, win: WinId, zoom: f32) -> Point {
        let old = self.logical_viewport(sref, win);
        let Some(size) = self.window_pixel_size_any(win) else {
            return old.scroll;
        };
        let half = Point {
            x: size.width as f32 / 2.0,
            y: size.height as f32 / 2.0,
        };
        let ratio = zoom / old.zoom;
        let is_sizing = self.table.sizing_window(sref.id) == Some(win);
        if let Some(meta) = self.canvas_meta.get_mut(&sref)
            && let Some(content) = &mut meta.content_size
        {
            if is_sizing {
                // Üretici gerçek boyutu bildirene kadar tahmin; yoksa eski sınıra kırpılır.
                content.width = (content.width as f32 * ratio).round() as u32;
                content.height = (content.height as f32 * ratio).round() as u32;
            }
            Point {
                x: (old.scroll.x + half.x) * ratio - half.x,
                y: (old.scroll.y + half.y) * ratio - half.y,
            }
        } else {
            Point {
                x: old.scroll.x + half.x / old.zoom - half.x / zoom,
                y: old.scroll.y + half.y / old.zoom - half.y / zoom,
            }
        }
    }

    fn apply_viewport(
        &mut self,
        win: WinId,
        _buf: BufId,
        sref: SurfaceRef,
        raw_vp: ViewportState,
        force_send: bool,
    ) {
        let win_size = self.window_pixel_size_any(win);
        let (has_content_size, clamp_content, connected, last_sent_vp) =
            match self.canvas_meta.get(&sref) {
                Some(m) => (
                    m.content_size.is_some(),
                    m.content_size.or(m.buf_size),
                    m.connected,
                    m.last_sent_vp,
                ),
                None => return,
            };

        let clamped = match (clamp_content, win_size) {
            // Üreticinin bildirdiği boyut zoom'u zaten içerir; sınır ekran pikselinde hesaplanır.
            (Some(content), Some(wsize)) if has_content_size => ViewportState {
                zoom: raw_vp.normalized().zoom,
                ..ViewportState::new(raw_vp.scroll, 1.0).clamped_to(content, wsize)
            },
            (Some(content), Some(wsize)) => raw_vp.clamped_to(content, wsize),
            _ => raw_vp.normalized(),
        };

        if has_content_size {
            self.producer_viewports.insert(win, clamped);
            self.table.set_viewport(win, ViewportState::default());
        } else {
            self.producer_viewports.remove(&win);
            self.table.set_viewport(win, clamped);
        }

        if (clamped.scroll.x - raw_vp.scroll.x).abs() > 1e-3
            || (clamped.scroll.y - raw_vp.scroll.y).abs() > 1e-3
            || (clamped.zoom - raw_vp.zoom).abs() > 1e-3
        {
            self.notify_lua_viewport(win, clamped.scroll.x, clamped.scroll.y, clamped.zoom);
        }

        if connected && self.table.sizing_window(sref.id) == Some(win) {
            let ipc_vp = IpcViewport {
                scroll_x: clamped.scroll.x,
                scroll_y: clamped.scroll.y,
                zoom: clamped.zoom,
                size: win_size.unwrap_or(self.output_size),
            };
            if (force_send || last_sent_vp != Some(ipc_vp))
                && let Some(srv) = &self.canvas_server
            {
                let _ = srv.send(sref, CanvasCmd::Viewport(ipc_vp));
                if let Some(m) = self.canvas_meta.get_mut(&sref) {
                    m.last_sent_vp = Some(ipc_vp);
                }
            }
        }
    }

    fn logical_viewport(&self, sref: SurfaceRef, win: WinId) -> ViewportState {
        if self
            .canvas_meta
            .get(&sref)
            .is_some_and(|m| m.content_size.is_some())
        {
            self.producer_viewports
                .get(&win)
                .copied()
                .unwrap_or_default()
        } else {
            self.table.viewport(win)
        }
    }

    fn handle_lua_focus(&mut self, buf: BufId) {
        let Some(sref) = self.table.surface_for_buf(buf) else {
            return;
        };
        if !self.wayland_meta.contains_key(&sref) && !self.canvas_meta.contains_key(&sref) {
            return;
        }
        let key = ImageKey {
            owner: sref,
            part: PartId(0),
        };
        let mut routes = self.router.set_keyboard_focus(Some(key));
        routes.extend(self.router.set_mode(InputMode::Passthrough));
        self.apply_routes(routes);
        self.mark_scene_dirty_or_rebuild();
    }

    fn collect_embed_sync(&self) -> HashMap<BufId, EmbedSync> {
        let mut out: HashMap<BufId, EmbedSync> = HashMap::new();
        if self.embeds.is_empty() {
            return out;
        }
        let cell = self.renderer.cell_size();
        let mut runs_buf = Vec::new();
        for (grid_id, placement) in &self.published_grids.placements {
            if !placement.visible {
                continue;
            }
            let Some(win) = placement.win else {
                continue;
            };
            let Some(app_buf) = self.table.buf_for_win(win) else {
                continue;
            };
            if !self.embeds.has_app(app_buf) {
                continue;
            }
            let Some(grid) = self.published_grids.grids.get(grid_id) else {
                continue;
            };
            let m = self
                .published_grids
                .margins
                .get(grid_id)
                .copied()
                .unwrap_or_default();
            let c_left = m.left;
            let c_top = m.top;
            let c_right = grid.width.saturating_sub(m.right);
            let c_bottom = grid.height.saturating_sub(m.bottom);
            if c_right <= c_left || c_bottom <= c_top {
                continue;
            }
            scan_into(grid, &mut runs_buf);
            for run in &runs_buf {
                let Some(spec) = self.embeds.get(app_buf, run.id) else {
                    continue;
                };
                let valid_w = spec.cols.saturating_sub(run.src_col).min(run.width);
                let valid_h = spec.rows.saturating_sub(run.src_row).min(run.height);
                if valid_w == 0 || valid_h == 0 {
                    continue;
                }
                let r_right = run.grid_col.saturating_add(valid_w);
                let r_bottom = run.grid_row.saturating_add(valid_h);
                if r_right <= c_left
                    || run.grid_col >= c_right
                    || r_bottom <= c_top
                    || run.grid_row >= c_bottom
                {
                    continue;
                }
                let entry = out.entry(spec.source).or_insert(EmbedSync {
                    visible: false,
                    size: None,
                });
                entry.visible = true;
                if cell.width > 0 && cell.height > 0 {
                    let px = Size {
                        width: spec.cols.saturating_mul(cell.width),
                        height: spec.rows.saturating_mul(cell.height),
                    };
                    if px.width > 0 && px.height > 0 {
                        entry.size = Some(match entry.size {
                            Some(prev) => Size {
                                width: prev.width.max(px.width),
                                height: prev.height.max(px.height),
                            },
                            None => px,
                        });
                    }
                }
            }
        }
        out
    }

    fn initial_embed_size(&self, buf: BufId) -> Option<Size> {
        if self.embeds.is_empty() {
            return None;
        }
        let cell = self.renderer.cell_size();
        self.collect_embed_sync()
            .get(&buf)
            .and_then(|e| e.size)
            .or_else(|| self.embeds.max_size_for_source(buf, cell))
    }

    fn sync_surfaces(&mut self) {
        let embed_sync = self.collect_embed_sync();
        let canvas_refs: Vec<SurfaceRef> = self.canvas_meta.keys().copied().collect();
        for sref in canvas_refs {
            let vis_wins = self.table.visible_windows(sref.id, &self.published_grids);
            let sizing_win = self.table.sizing_window(sref.id);

            let (buf, connected, prev_visible, prev_size, prev_scale, last_vis_sent, buf_size) =
                match self.canvas_meta.get(&sref) {
                    Some(m) => (
                        m.buf,
                        m.connected,
                        m.visible,
                        m.last_sent_size,
                        m.last_sent_scale,
                        m.last_sent_visible,
                        m.buf_size,
                    ),
                    None => continue,
                };
            let embed = embed_sync.get(&buf);
            let visible = !vis_wins.is_empty() || embed.is_some_and(|e| e.visible);
            let sizing_size = sizing_win
                .and_then(|w| self.window_pixel_size(w))
                .or_else(|| embed.and_then(|e| e.size));

            if let Some(m) = self.canvas_meta.get_mut(&sref) {
                m.visible = visible;
            }

            if connected {
                if let Some(size) = sizing_size
                    && size.width > 0
                    && size.height > 0
                    && (prev_size != Some(size) || prev_scale != Some(self.output_scale))
                    && let Some(srv) = &self.canvas_server
                {
                    let _ = srv.send(
                        sref,
                        CanvasCmd::Resized {
                            size,
                            scale: self.output_scale,
                        },
                    );
                    if let Some(m) = self.canvas_meta.get_mut(&sref) {
                        m.last_sent_size = Some(size);
                        m.last_sent_scale = Some(self.output_scale);
                    }
                }
                if last_vis_sent != Some(visible)
                    && let Some(srv) = &self.canvas_server
                {
                    let _ = srv.send(sref, CanvasCmd::Visible(visible));
                    if let Some(m) = self.canvas_meta.get_mut(&sref) {
                        m.last_sent_visible = Some(visible);
                    }
                }
                if let Some(win) = sizing_win {
                    let vp = self.logical_viewport(sref, win);
                    self.apply_viewport(win, buf, sref, vp, false);
                }
            }

            if visible != prev_visible {
                self.update_visibility_state(sref, buf, visible, buf_size);
            }
            if !visible {
                self.leave_hidden_surface(sref);
            }
        }

        let wayland_refs: Vec<SurfaceRef> = self.wayland_meta.keys().copied().collect();
        for sref in wayland_refs {
            let vis_wins = self.table.visible_windows(sref.id, &self.published_grids);

            let (buf, prev_visible, prev_size, last_vis_sent, buf_size) =
                match self.wayland_meta.get(&sref) {
                    Some(m) => (
                        m.buf,
                        m.visible,
                        m.last_sent_size,
                        m.last_sent_visible,
                        m.buf_size,
                    ),
                    None => continue,
                };
            let embed = embed_sync.get(&buf);
            let visible = !vis_wins.is_empty() || embed.is_some_and(|e| e.visible);
            let sizing_size = self
                .table
                .sizing_window(sref.id)
                .and_then(|w| self.window_pixel_size(w))
                .or_else(|| embed.and_then(|e| e.size));

            if let Some(m) = self.wayland_meta.get_mut(&sref) {
                m.visible = visible;
            }

            if let Some(size) = sizing_size
                && size.width > 0
                && size.height > 0
                && prev_size != Some(size)
                && let Some(wl) = &self.wayland
            {
                wl.send(WaylandCmd::Configure(sref, size));
                if let Some(m) = self.wayland_meta.get_mut(&sref) {
                    m.last_sent_size = Some(size);
                }
            }

            if last_vis_sent != Some(visible)
                && let Some(wl) = &self.wayland
            {
                wl.send(WaylandCmd::Visible(sref, visible));
                if visible {
                    wl.send(WaylandCmd::FrameTick);
                    self.last_frame_tick = Instant::now();
                }
                if let Some(m) = self.wayland_meta.get_mut(&sref) {
                    m.last_sent_visible = Some(visible);
                }
            }

            if visible != prev_visible {
                self.update_visibility_state(sref, buf, visible, buf_size);
            }

            if !visible {
                self.leave_hidden_surface(sref);
            }
        }
    }

    /// Görünmeyen surface klavyeyi tutmaya devam etmesin.
    fn leave_hidden_surface(&mut self, sref: SurfaceRef) {
        if self.router.mode() == InputMode::Passthrough
            && self
                .router
                .keyboard_focus()
                .is_some_and(|k| k.owner.id == sref.id)
        {
            let routes = self.router.set_mode(InputMode::Neovim);
            self.apply_routes(routes);
        }
    }

    fn update_visibility_state(
        &mut self,
        sref: SurfaceRef,
        buf: BufId,
        visible: bool,
        size: Option<Size>,
    ) {
        let Some(state) = self.table.entry(sref.id).map(|e| e.state.clone()) else {
            return;
        };
        if visible && state == SurfaceState::Suspended {
            let _ = self.table.transition(sref, SurfaceState::Ready);
            self.notify_lua_state(buf, "Ready", size_info_value(size));
        } else if !visible && state == SurfaceState::Ready {
            let _ = self.table.transition(sref, SurfaceState::Suspended);
            self.notify_lua_state(buf, "Suspended", Value::Map(Vec::new()));
        }
    }

    fn handle_platform_event(&mut self, event: PlatformEvent) {
        match &event {
            PlatformEvent::Key(k) => {
                self.current_modifiers = k.modifiers;
                // Değiştirici bilgisi tuş olayından sonra gelir: Ctrl'ün kendi basış ve bırakışı
                // eski durumu taşır, Ctrl+tık bunu kullanamaz.
                if k.keysym.starts_with("Control_") {
                    self.current_modifiers.ctrl = k.pressed;
                }
                // winit yeni durumu tuş olayından sonra bildirir; bırakılan değiştirici
                // sonraki fare olayına yapışmasın.
                if !k.pressed {
                    let mods = &mut self.current_modifiers;
                    match k.evdev {
                        42 | 54 => mods.shift = false,
                        56 => mods.alt = false,
                        125 | 126 => mods.logo = false,
                        _ => {}
                    }
                }
            }
            PlatformEvent::Modifiers(m) => {
                self.current_modifiers = *m;
                return;
            }
            PlatformEvent::Focus(false) => {
                self.current_modifiers = Modifiers::default();
                self.last_mouse_cell = None;
                self.nvim_drag_button = None;
            }
            PlatformEvent::Pointer(PointerEvent::Motion { position }) => {
                self.last_pointer_pos = *position;
            }
            PlatformEvent::Pointer(PointerEvent::Leave) => {
                self.last_mouse_cell = None;
            }
            PlatformEvent::Resize { size, scale } => {
                self.handle_resize(*size, *scale);
                return;
            }
            PlatformEvent::CloseRequested => {
                self.request_close();
                return;
            }
            _ => {}
        }
        if !self.foreign_uis.is_empty() {
            return;
        }

        let hit = match &event {
            PlatformEvent::Pointer(PointerEvent::Leave) => None,
            PlatformEvent::Pointer(_) => self.pointer_hit_for_event(&event, self.last_pointer_pos),
            _ => None,
        };
        let routes = self.router.handle(&event, hit);
        self.apply_routes(routes);
    }

    fn handle_resize(&mut self, size: Size, scale: f64) {
        let scale = sanitize_scale(scale);
        let scale_changed = (scale - self.output_scale).abs() > 1e-4;
        self.output_size = size;
        self.output_scale = scale;

        if let Some(ws) = &self.window_surface {
            ws.resize(&self.renderer, size);
        }
        if scale_changed {
            self.renderer
                .set_font(font_options(&self.font_family, self.font_size, scale));
        }

        self.relayout();
    }

    /// Geçersiz ailede eski font kalır ve Neovim'e bildirilir.
    fn apply_font(&mut self, family: &str, size: f32) {
        let family = if family.is_empty() {
            self.initial_font.0.clone()
        } else {
            family.to_owned()
        };
        if !self.renderer.has_font_family(&family) {
            tracing::warn!(family, "font bulunamadı");
            if let Some(nvim) = &self.nvim {
                let _ = nvim.notify(
                    "nvim_exec_lua",
                    vec![
                        Value::from("require('nvgui')._on_font_rejected(...)"),
                        Value::Array(vec![Value::from(family)]),
                    ],
                );
            }
            return;
        }
        self.font_family = family;
        self.font_size = if size > 0.0 {
            size.clamp(6.0, 72.0)
        } else {
            self.initial_font.1
        };
        self.base_font_size = self.font_size;
        self.refresh_font();
    }

    fn refresh_font(&mut self) {
        self.renderer.set_font(font_options(
            &self.font_family,
            self.font_size,
            self.output_scale,
        ));
        self.relayout();
    }

    /// Pencere ya da hücre boyutu değişince grid'i, yüzeyleri ve sahneyi yeniden kurar.
    fn relayout(&mut self) {
        if !self.foreign_uis.is_empty() {
            self.show_foreign_ui_notice();
            return;
        }
        self.maybe_resize_nvim_grid();
        if !self.in_redraw_batch {
            self.sync_surfaces();
            self.rebuild_scene();
        } else {
            self.scene_dirty = true;
        }
        self.redraw_needed = true;
    }

    fn maybe_resize_nvim_grid(&mut self) {
        if !self.ui_attached {
            return;
        }
        let (cols, rows) = compute_grid_size(self.output_size, self.renderer.cell_size());
        if (cols, rows) == self.attached_grid_size {
            return;
        }
        if let Some(nvim) = &self.nvim {
            let args = vec![Value::from(cols), Value::from(rows)];
            if let Err(err) = nvim.notify("nvim_ui_try_resize", args) {
                tracing::warn!(error = %err, "nvim_ui_try_resize gönderilemedi");
            } else {
                self.attached_grid_size = (cols, rows);
            }
        }
    }

    fn request_close(&mut self) {
        if self.router.mode() == InputMode::Passthrough {
            let routes = self.router.set_mode(InputMode::Neovim);
            self.apply_routes(routes);
        }
        if self.is_remote_server {
            if let Some(nvim) = &self.nvim
                && !nvim.is_closed()
            {
                if let Some(chan) = self.nvim_chan {
                    let _ = nvim.notify(
                        "nvim_exec_lua",
                        vec![
                            Value::from(
                                "local ok, m = pcall(require, 'nvgui'); if ok then m._detach(...) end",
                            ),
                            Value::Array(vec![Value::from(chan)]),
                        ],
                    );
                }
                let _ = nvim.notify("nvim_ui_detach", Vec::new());
            }
            self.ui_attached = false;
            self.should_exit = true;
            return;
        }
        let Some(nvim) = &self.nvim else {
            self.should_exit = true;
            return;
        };
        if nvim.is_closed() {
            self.should_exit = true;
            return;
        }
        match nvim.request("nvim_command", vec![Value::from("confirm qa")]) {
            Ok(id) => {
                self.pending_requests
                    .insert(id, PendingRequest::CloseConfirm);
            }
            Err(err) => {
                tracing::warn!(error = %err, "confirm qa gönderilemedi");
                self.should_exit = true;
            }
        }
    }

    fn pointer_hit_for_event(&self, event: &PlatformEvent, pos: Point) -> Option<Hit> {
        let hit = hit_test(
            &self.scene,
            &self.published_grids,
            self.renderer.cell_size(),
            pos,
        )?;
        // Canvas üzerindeki tekerlek olayı, alttaki pencerenin grid'ine NvimMouse olarak iletilir.
        if let PlatformEvent::Pointer(PointerEvent::Scroll { .. }) = event
            && !self.router.is_pointer_grabbed()
            && let InputTarget::Image(key) = hit.target
            && !self.router.wants_pointer(key.owner.id)
            && self
                .table
                .entry(key.owner.id)
                .is_some_and(|e| e.kind == SurfaceKind::Canvas)
        {
            return self.grid_hit_at(pos);
        }
        Some(hit)
    }

    fn grid_hit_at(&self, p: Point) -> Option<Hit> {
        let cell = self.renderer.cell_size();
        if cell.width == 0 || cell.height == 0 || !p.x.is_finite() || !p.y.is_finite() {
            return None;
        }
        for node in self.scene.nodes.iter().rev() {
            if !node.clip.contains(p) {
                continue;
            }
            if let Draw::Grid { grid, origin } = node.draw {
                let placement = self.published_grids.placements.get(&grid)?;
                if !placement.visible || (placement.floating && !placement.mouse) {
                    continue;
                }
                let g = self.published_grids.grids.get(&grid)?;
                let local = Point {
                    x: (p.x - origin.x) / cell.width as f32,
                    y: (p.y - origin.y) / cell.height as f32,
                };
                if local.x >= 0.0
                    && local.y >= 0.0
                    && local.x < g.width as f32
                    && local.y < g.height as f32
                {
                    return Some(Hit {
                        target: InputTarget::Grid(grid),
                        local,
                    });
                }
            }
        }
        None
    }

    fn apply_routes(&mut self, routes: Vec<Route>) {
        for route in routes {
            match route {
                Route::NvimInput(key) => {
                    if let Some(s) = nvgui_nvim::nvim_key(&key)
                        && let Some(nvim) = &self.nvim
                    {
                        let _ = nvim.notify("nvim_input", vec![Value::from(s)]);
                    }
                }
                Route::NvimMouse { grid, local, event } => {
                    self.send_nvim_mouse(grid, local, event);
                }
                Route::SurfaceKey { target, key } => {
                    if self.canvas_meta.contains_key(&target.owner) {
                        if let Some(srv) = &self.canvas_server {
                            let _ = srv.send(target.owner, CanvasCmd::Key(key));
                        }
                    } else if let Some(wl) = &self.wayland {
                        wl.send(WaylandCmd::Key(key));
                    }
                }
                Route::SurfacePointer {
                    target,
                    local,
                    event,
                } => {
                    let canvas = self.canvas_meta.contains_key(&target.owner);
                    if matches!(event, PointerEvent::Button { pressed: true, .. })
                        && (canvas || self.router.keyboard_focus() == Some(target))
                    {
                        self.focus_window_under_pointer();
                    }
                    if canvas {
                        self.send_canvas_pointer(target.owner, local, event);
                    } else if let Some(wl) = &self.wayland {
                        wl.send(WaylandCmd::Pointer {
                            target,
                            local,
                            event,
                        });
                    }
                }
                Route::CanvasPress { target } => self.handle_canvas_press(target),
                Route::CanvasDrag { target, delta } => self.handle_canvas_drag(target, delta),
                Route::CanvasDragEnd { target } => {
                    if let Some(local) = self
                        .canvas_meta
                        .get_mut(&target.owner)
                        .and_then(|m| m.pointer_local.take())
                    {
                        self.send_pointer_action(target.owner, "end", Some((target, local)));
                    }
                    if let Some(meta) = self.canvas_meta.get_mut(&target.owner) {
                        meta.pointer = None;
                        meta.press_sent = false;
                    }
                    if let Some(win) = self.canvas_drag_win.take() {
                        let vp = self.logical_viewport(target.owner, win);
                        self.notify_lua_viewport(win, vp.scroll.x, vp.scroll.y, vp.zoom);
                    }
                }
                Route::CanvasClick {
                    target,
                    local,
                    button,
                } => {
                    // Sürüklemeli canvas'ta sol basış zaten iletildi.
                    let sent = button == BTN_LEFT
                        && self.canvas_meta.get_mut(&target.owner).is_some_and(|m| {
                            m.pointer = None;
                            std::mem::take(&mut m.press_sent)
                        });
                    if !sent {
                        self.handle_canvas_click(target, local, button);
                    }
                }
                Route::KeyboardFocus(focus) => {
                    // Compositor canvas'ları tanımaz; onların tuşları soketten gider.
                    let focus = focus.filter(|k| self.wayland_meta.contains_key(&k.owner));
                    // Odak hedef dışına kaymadan önce özel teklifi kaldır.
                    if self
                        .private_target()
                        .is_some_and(|target| focus.map(|k| k.owner) != Some(target))
                    {
                        self.clear_private();
                    }
                    if let Some(wl) = &self.wayland {
                        #[cfg(test)]
                        self.wayland_cmds_for_test
                            .push(WaylandCmd::KeyboardFocus(focus));
                        wl.send(WaylandCmd::KeyboardFocus(focus));
                    }
                }
                Route::ModeChanged(mode) => {
                    tracing::info!(?mode, "girdi modu değişti");
                    self.update_title();
                    self.mark_scene_dirty_or_rebuild();
                }
            }
        }
        self.sync_canvas_focus();
    }

    fn send_canvas_pointer(&self, sref: SurfaceRef, local: Point, event: PointerEvent) {
        let Some(srv) = &self.canvas_server else {
            return;
        };
        let mods = self.current_modifiers;
        let pointer = |kind, button| {
            CanvasCmd::Pointer(CanvasPointer {
                kind,
                x: local.x,
                y: local.y,
                button,
                mods,
            })
        };
        let cmd = match event {
            PointerEvent::Motion { .. } => pointer(PointerKind::Motion, 0),
            PointerEvent::Button { button, pressed } => pointer(
                if pressed {
                    PointerKind::Press
                } else {
                    PointerKind::Release
                },
                button,
            ),
            PointerEvent::Leave => pointer(PointerKind::Leave, 0),
            PointerEvent::Scroll { dx, dy } => CanvasCmd::Scroll(CanvasScroll {
                x: local.x,
                y: local.y,
                dx,
                dy,
                mods,
            }),
        };
        let _ = srv.send(sref, cmd);
    }

    /// Klavye odağı değiştiyse ilgili canvas üreticilerine bildirir.
    fn sync_canvas_focus(&mut self) {
        let now = (self.router.mode() == InputMode::Passthrough)
            .then(|| self.router.keyboard_focus())
            .flatten()
            .map(|k| k.owner)
            .filter(|s| self.canvas_meta.contains_key(s) && self.router.wants_pointer(s.id));
        if now == self.canvas_focus {
            return;
        }
        if let Some(srv) = &self.canvas_server {
            if let Some(old) = self.canvas_focus {
                let _ = srv.send(old, CanvasCmd::Focus(false));
            }
            if let Some(new) = now {
                let _ = srv.send(new, CanvasCmd::Focus(true));
            }
        }
        self.canvas_focus = now;
    }

    fn send_nvim_mouse(&mut self, grid: GridId, local: Point, event: PointerEvent) {
        let Some(nvim) = &self.nvim else {
            return;
        };
        let mut row = local.y.max(0.0).floor() as u32;
        let mut col = local.x.max(0.0).floor() as u32;
        let mut grid = grid;
        let mods = self.current_modifiers;

        if matches!(event, PointerEvent::Button { pressed: true, .. }) {
            self.nvim_screen_drag = self.on_float_edge(grid, row, col);
        }
        let cell = self.renderer.cell_size();
        if self.nvim_screen_drag && cell.width > 0 && cell.height > 0 {
            grid = GridId(0);
            row = (self.last_pointer_pos.y.max(0.0) / cell.height as f32) as u32;
            col = (self.last_pointer_pos.x.max(0.0) / cell.width as f32) as u32;
        }

        match event {
            PointerEvent::Button { button, pressed } => {
                let Some(btn) = map_mouse_button(button) else {
                    return;
                };
                let action = if pressed {
                    self.nvim_drag_button = Some(btn);
                    self.last_mouse_cell = Some((grid, row, col));
                    MouseAction::Press
                } else {
                    self.nvim_drag_button = None;
                    MouseAction::Release
                };
                let args = nvgui_nvim::nvim_mouse(btn, action, mods, grid, row, col);
                let _ = nvim.notify("nvim_input_mouse", args);
            }
            PointerEvent::Motion { .. } => {
                if self.last_mouse_cell == Some((grid, row, col)) {
                    return;
                }
                self.last_mouse_cell = Some((grid, row, col));
                let (btn, action) = match self.nvim_drag_button {
                    Some(b) => (b, MouseAction::Drag),
                    None => (MouseButton::Move, MouseAction::Press),
                };
                let args = nvgui_nvim::nvim_mouse(btn, action, mods, grid, row, col);
                let _ = nvim.notify("nvim_input_mouse", args);
            }
            PointerEvent::Scroll { dx, dy } => {
                if dy != 0.0 {
                    let action = if dy > 0.0 {
                        MouseAction::Down
                    } else {
                        MouseAction::Up
                    };
                    let args =
                        nvgui_nvim::nvim_mouse(MouseButton::Wheel, action, mods, grid, row, col);
                    let _ = nvim.notify("nvim_input_mouse", args);
                }
                if dx != 0.0 {
                    let action = if dx > 0.0 {
                        MouseAction::Right
                    } else {
                        MouseAction::Left
                    };
                    let args =
                        nvgui_nvim::nvim_mouse(MouseButton::Wheel, action, mods, grid, row, col);
                    let _ = nvim.notify("nvim_input_mouse", args);
                }
            }
            PointerEvent::Leave => {
                self.last_mouse_cell = None;
            }
        }
    }

    fn canvas_position(&self, owner: SurfaceRef) -> Option<(ImageKey, Point)> {
        let hit = hit_test(
            &self.scene,
            &self.published_grids,
            self.renderer.cell_size(),
            self.last_pointer_pos,
        )?;
        match hit.target {
            InputTarget::Image(key) if key.owner == owner => Some((key, hit.local)),
            _ => None,
        }
    }

    fn send_pointer_action(
        &mut self,
        owner: SurfaceRef,
        action: &str,
        pos: Option<(ImageKey, Point)>,
    ) {
        let mut fields = vec![
            (Value::from("type"), Value::from("pointer")),
            (Value::from("action"), Value::from(action)),
        ];
        if let Some((key, p)) = pos
            && let Some(size) = self.image_sizes.get(&key)
        {
            fields.push((
                Value::from("u"),
                Value::from((p.x / size.width.max(1) as f32).clamp(0., 1.)),
            ));
            fields.push((
                Value::from("v"),
                Value::from((p.y / size.height.max(1) as f32).clamp(0., 1.)),
            ));
        }
        let mut raw = Vec::new();
        if let Err(err) = rmpv::encode::write_value(&mut raw, &Value::Map(fields)) {
            tracing::warn!(%err,"fare iletisi kodlanamadı");
        } else if let Some(srv) = &self.canvas_server
            && let Err(err) = srv.send(owner, CanvasCmd::Message(raw))
        {
            tracing::warn!(%err,"fare iletisi gönderilemedi");
        }
    }

    /// Yüzen grid'in en dış halkası mı (kenarlık varsa orasıdır).
    fn on_float_edge(&self, grid: GridId, row: u32, col: u32) -> bool {
        let floating = self
            .published_grids
            .placements
            .get(&grid)
            .is_some_and(|p| p.floating);
        floating
            && self
                .published_grids
                .grids
                .get(&grid)
                .is_some_and(|g| row == 0 || col == 0 || row + 1 >= g.height || col + 1 >= g.width)
    }

    fn handle_canvas_press(&mut self, target: ImageKey) {
        if self
            .canvas_meta
            .get(&target.owner)
            .is_some_and(|m| m.pointer_drag == Some(true))
            && let Some(pos) = self.canvas_position(target.owner)
            && let Some(meta) = self.canvas_meta.get_mut(&target.owner)
        {
            meta.pointer_local = Some(pos.1);
            self.send_pointer_action(target.owner, "start", Some(pos));
        } else if let Some(meta) = self.canvas_meta.get_mut(&target.owner)
            && meta.drag
        {
            meta.pointer = hit_test(
                &self.scene,
                &self.published_grids,
                self.renderer.cell_size(),
                self.last_pointer_pos,
            )
            .filter(|h| h.target == InputTarget::Image(target))
            .map(|h| h.local);
            meta.press_sent = meta.pointer.is_some();
            if let Some(local) = meta.pointer {
                self.handle_canvas_click(target, local, BTN_LEFT);
            }
        }
        let win = self.focus_window_under_pointer();
        self.canvas_drag_win = win
            .filter(|w| self.table.buf_for_win(*w) == self.table.buf_for_surface(target.owner.id));
    }

    /// Tıklanan surface'in penceresini Neovim'de etkin yapar; çıkışta kullanıcı orada kalır.
    fn focus_window_under_pointer(&mut self) -> Option<WinId> {
        let hit = self.grid_hit_at(self.last_pointer_pos)?;
        let InputTarget::Grid(grid) = hit.target else {
            return None;
        };
        let win = self.published_grids.placements.get(&grid)?.win?;
        self.table.focus_window(win);
        if let Some(nvim) = &self.nvim {
            // Insert modundan surface'e geçilirse proxy buffer insert'te kalmasın.
            let _ = nvim.notify("nvim_command", vec![Value::from("stopinsert")]);
            let _ = nvim.notify("nvim_set_current_win", vec![Value::from(win.0)]);
        }
        self.sync_surfaces();
        Some(win)
    }

    fn handle_canvas_drag(&mut self, target: ImageKey, delta: Point) {
        // Üretici kendi ölçeklediği içerikte kaydırma zaten ekran pikselidir.
        let scale = match (self.canvas_meta.get(&target.owner), self.canvas_drag_win) {
            (Some(meta), Some(win)) if meta.content_size.is_none() => {
                self.logical_viewport(target.owner, win).zoom
            }
            _ => 1.0,
        };
        if let Some(local) = self
            .canvas_meta
            .get_mut(&target.owner)
            .and_then(|m| m.pointer_local.as_mut())
        {
            local.x += delta.x / scale;
            local.y += delta.y / scale;
            let p = *local;
            self.send_pointer_action(target.owner, "move", Some((target, p)));
            return;
        }
        // Başlangıçtaki yüzeye kilitli kalır. Sıfır, yeni bir basış olmadan hareketi belirtir.
        if let Some(point) = self
            .canvas_meta
            .get_mut(&target.owner)
            .and_then(|m| m.pointer.as_mut())
        {
            point.x += delta.x / scale;
            point.y += delta.y / scale;
            let local = *point;
            self.handle_canvas_click(target, local, 0);
            return;
        }
        let Some(win) = self.canvas_drag_win else {
            return;
        };
        let sref = target.owner;
        let Some(meta) = self.canvas_meta.get(&sref) else {
            return;
        };
        let buf = meta.buf;
        let vp = self.logical_viewport(sref, win);
        let moved = ViewportState::new(
            Point {
                x: vp.scroll.x - delta.x / scale,
                y: vp.scroll.y - delta.y / scale,
            },
            vp.zoom,
        );
        self.apply_viewport(win, buf, sref, moved, false);
        self.mark_scene_dirty_or_rebuild();
    }

    fn handle_canvas_click(&mut self, target: ImageKey, local: Point, button: u32) {
        if button == BTN_LEFT
            && let Some(meta) = self.canvas_meta.get_mut(&target.owner)
            && meta.pointer_drag.is_some()
        {
            let drawing = meta.pointer_local.take().is_some();
            if self.current_modifiers.ctrl || drawing {
                self.send_pointer_action(
                    target.owner,
                    if self.current_modifiers.ctrl {
                        "reverse"
                    } else {
                        "end"
                    },
                    Some((target, local)),
                );
                return;
            }
        }
        if let Some(size) = self.image_sizes.get(&target).copied()
            && size.width > 0
            && size.height > 0
            && let Some(srv) = &self.canvas_server
        {
            let u = (local.x / size.width as f32).clamp(0.0, 1.0);
            let v = (local.y / size.height as f32).clamp(0.0, 1.0);
            let _ = srv.send(target.owner, CanvasCmd::Click { u, v, button });
        }
    }

    fn poll_processes(&mut self, now: Instant) {
        let mut finished = Vec::new();
        let mut ended = Vec::new();
        self.closing_producers.retain_mut(|proc| {
            if proc.tick_close(now) {
                ended.push(proc.surface);
                false
            } else {
                true
            }
        });
        for sr in ended {
            if let Some(entry) = self.table.entry(sr.id)
                && entry.surface == sr
                && matches!(
                    entry.state,
                    SurfaceState::Disconnected | SurfaceState::Failed(_)
                )
            {
                let state = if entry.state == SurfaceState::Disconnected {
                    "Disconnected"
                } else {
                    "Failed"
                };
                self.notify_lua_state(
                    entry.owner,
                    state,
                    Value::Map(vec![("update".into(), true.into())]),
                );
            }
        }

        let mut disconnect_notices = Vec::new();
        let pending = std::mem::take(&mut self.pending_disconnects);
        for mut pd in pending {
            if !self.table.is_current(pd.sref) {
                pd.proc.begin_graceful_stop(now);
                self.closing_producers.push(pd.proc);
                continue;
            }
            if let Some(code) = pd.proc.try_reap() {
                disconnect_notices.push((pd.buf, code));
            } else if now >= pd.deadline {
                pd.proc.begin_graceful_stop(now);
                self.closing_producers.push(pd.proc);
                disconnect_notices.push((pd.buf, None));
            } else {
                pd.next_poll = (now + EXIT_CODE_POLL_INTERVAL).min(pd.deadline);
                self.pending_disconnects.push(pd);
            }
        }
        for (buf, code) in disconnect_notices {
            self.notify_lua_state(buf, "Disconnected", disconnected_info_value(code));
        }

        let mut any_initializing = false;
        let refs: Vec<SurfaceRef> = self.canvas_meta.keys().copied().collect();
        for sref in refs {
            let Some(meta) = self.canvas_meta.get_mut(&sref) else {
                continue;
            };
            if meta.connected {
                continue;
            }
            any_initializing = true;
            if let Some(proc) = meta.proc.as_mut()
                && let Some(code) = proc.try_reap()
            {
                finished.push((sref, code));
            }
        }

        for (sref, code) in finished {
            let msg = match code {
                Some(c) => format!("üretici bağlanmadan çıktı (kod {c})"),
                None => "üretici bağlanmadan sonlandı".to_owned(),
            };
            if let Some(buf) = self.table.buf_for_surface(sref.id) {
                self.fail_canvas_surface(sref, buf, msg);
            }
        }

        self.init_poll_at = if any_initializing {
            Some(now + INIT_POLL_INTERVAL)
        } else {
            None
        };
    }

    fn has_visible_wayland_callbacks(&self) -> bool {
        self.output_visible
            && self
                .wayland
                .as_ref()
                .is_some_and(WaylandHandle::has_pending_callbacks)
    }

    fn window_pixel_size(&self, win: WinId) -> Option<Size> {
        content_pixel_size(&self.published_grids, win, self.renderer.cell_size())
    }

    fn window_pixel_size_any(&self, win: WinId) -> Option<Size> {
        self.window_pixel_size(win)
            .or_else(|| content_pixel_size(&self.pending_grids, win, self.renderer.cell_size()))
    }

    fn sizing_window_size(&self, surface: SurfaceId) -> Option<Size> {
        let win = self.table.sizing_window(surface)?;
        self.window_pixel_size_any(win)
    }

    fn mark_scene_dirty_or_rebuild(&mut self) {
        if self.in_redraw_batch {
            self.scene_dirty = true;
        } else {
            self.rebuild_scene();
            self.redraw_needed = true;
        }
    }

    fn rebuild_scene(&mut self) {
        let passthrough = if self.router.mode() == InputMode::Passthrough {
            self.router.keyboard_focus().map(|k| k.owner.id)
        } else {
            None
        };
        self.scene = build_scene(&SceneInput {
            grids: &self.published_grids,
            table: &self.table,
            embeds: &self.embeds,
            cell: self.renderer.cell_size(),
            output: self.output_size,
            parts: &self.parts,
            image_sizes: &self.image_sizes,
            passthrough,
        });
        if let Some(win)=self.transfer.drag
            && let Some(i)=self.scene.nodes.iter().position(|n|matches!(n.draw,Draw::Grid{grid,..} if self.published_grids.placements.get(&grid).and_then(|p|p.win)==Some(win))){
            let mut border=self.scene.nodes[i].clone();
            border.draw=Draw::Border{rgba:[1.0,136.0/255.0,0.0,1.0],width:2.0};
            let at=i+1+self.scene.nodes[i+1..].iter().take_while(|n|!matches!(n.draw,Draw::Grid{..})).count();
            self.scene.nodes.insert(at,border);
        }
    }

    fn update_title(&mut self) {
        let base = if self.nvim_title.is_empty() {
            DEFAULT_TITLE
        } else {
            self.nvim_title.as_str()
        };
        let next = if self.router.mode() == InputMode::Passthrough {
            format!("{base} [PASSTHROUGH]")
        } else {
            base.to_owned()
        };
        if next != self.last_title {
            self.last_title = next;
            self.title_dirty = true;
        }
    }

    fn reply(&self, script: &str, args: Vec<Value>) {
        if let Some(nvim) = &self.nvim
            && let Err(e) = nvim.notify("nvim_exec_lua", vec![script.into(), Value::Array(args)])
        {
            tracing::warn!(error=%e,"Lua yanıtı gönderilemedi");
        }
    }

    fn notify_lua_state(&mut self, buf: BufId, state: &str, mut info: Value) {
        self.reports.info(buf, state, &mut info);
        if let Some(sr) = self.table.surface_for_buf(buf)
            && let Value::Map(fields) = &mut info
        {
            fields.push(("generation".into(), sr.generation.into()));
        }
        let Some(nvim) = &self.nvim else {
            return;
        };
        if nvim.is_closed() {
            return;
        }
        let args = vec![
            Value::from(LUA_ON_STATE_SCRIPT),
            Value::Array(vec![Value::from(buf.0), Value::from(state), info]),
        ];
        if let Err(err) = nvim.notify("nvim_exec_lua", args) {
            tracing::debug!(?buf, state, error = %err, "_on_state gönderilemedi");
        }
    }

    fn notify_lua_viewport(&self, win: WinId, x: f32, y: f32, zoom: f32) {
        let Some(nvim) = &self.nvim else {
            return;
        };
        if nvim.is_closed() {
            return;
        }
        let args = vec![
            Value::from(LUA_ON_VIEWPORT_SCRIPT),
            Value::Array(vec![
                Value::from(win.0),
                Value::from(f64::from(x)),
                Value::from(f64::from(y)),
                Value::from(f64::from(zoom)),
            ]),
        ];
        if let Err(err) = nvim.notify("nvim_exec_lua", args) {
            tracing::debug!(?win, error = %err, "_on_viewport gönderilemedi");
        }
    }
}

impl Engine for Session {
    fn dispatch(&mut self, event: SessionEvent) -> bool {
        match event {
            SessionEvent::Nvim(ev) => self.handle_nvim_event(ev),
            SessionEvent::Wayland(ev) => self.handle_wayland_event(ev),
            SessionEvent::Platform(ev) => self.handle_platform_event(ev),
            SessionEvent::Presented => {
                if self.has_visible_wayland_callbacks()
                    && let Some(wl) = &self.wayland
                {
                    wl.send(WaylandCmd::FrameTick);
                    self.last_frame_tick = Instant::now();
                }
            }
            SessionEvent::Timer => {
                let now = Instant::now();
                self.poll_processes(now);
                let routes = self.router.tick(now);
                self.apply_routes(routes);
                if self.has_visible_wayland_callbacks()
                    && now >= self.last_frame_tick + self.frame_interval
                    && let Some(wl) = &self.wayland
                {
                    wl.send(WaylandCmd::FrameTick);
                    self.last_frame_tick = now;
                }
            }
        }
        std::mem::take(&mut self.redraw_needed)
    }

    fn scene(&self) -> &Scene {
        &self.scene
    }

    fn next_deadline(&self) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        let mut push = |t: Instant| {
            earliest = Some(match earliest {
                Some(cur) => cur.min(t),
                None => t,
            });
        };

        for pd in &self.pending_disconnects {
            push(pd.next_poll.min(pd.deadline));
        }
        for proc in &self.closing_producers {
            if let Some(d) = proc.next_deadline() {
                push(d);
            }
        }
        if let Some(d) = self.init_poll_at {
            push(d);
        }
        if let Some(d) = self.router.escape_deadline() {
            push(d);
        }
        if let Some(d) = self.private_deadline() {
            push(d);
        }
        if self.has_visible_wayland_callbacks() {
            push(self.last_frame_tick + self.frame_interval);
        }
        earliest
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        drop(self.nvim.take());
        let canvas_server = self.canvas_server.as_ref();
        for (sref, mut meta) in self.canvas_meta.drain() {
            if let Some(srv) = canvas_server {
                let _ = srv.send(sref, CanvasCmd::Close);
            }
            if let Some(mut proc) = meta.proc.take() {
                proc.terminate_blocking();
            }
        }
        for mut pd in self.pending_disconnects.drain(..) {
            pd.proc.terminate_blocking();
        }
        for mut proc in self.closing_producers.drain(..) {
            proc.terminate_blocking();
        }
        drop(self.canvas_server.take());
        drop(self.wayland.take());
        if self.owns_runtime_dir {
            let _ = std::fs::remove_dir_all(&self.runtime_dir);
        }
    }
}

fn sanitize_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn sanitize_font_size(size: f32) -> f32 {
    if size.is_finite() && size > 0.0 {
        size
    } else {
        14.0
    }
}

fn font_options(family: &str, size: f32, scale: f64) -> GpuOptions {
    let font_px = (sanitize_font_size(size) * sanitize_scale(scale) as f32).clamp(4.0, 256.0);
    GpuOptions {
        font_family: if family.is_empty() {
            "monospace".to_owned()
        } else {
            family.to_owned()
        },
        font_px,
    }
}

fn compute_grid_size(output: Size, cell: Size) -> (u32, u32) {
    let cols = output.width.checked_div(cell.width).unwrap_or(80).max(1);
    let rows = output.height.checked_div(cell.height).unwrap_or(24).max(1);
    (cols, rows)
}

fn disconnected_info_value(exit_code: Option<i32>) -> Value {
    let mut fields = vec![(Value::from("exited"), Value::from(true))];
    if let Some(code) = exit_code {
        fields.push((Value::from("code"), Value::from(code)));
    }
    Value::Map(fields)
}

fn size_info_value(size: Option<Size>) -> Value {
    match size {
        Some(s) => Value::Map(vec![
            (Value::from("width"), Value::from(s.width)),
            (Value::from("height"), Value::from(s.height)),
        ]),
        None => Value::Map(Vec::new()),
    }
}

fn map_mouse_button(button: u32) -> Option<MouseButton> {
    match button {
        BTN_LEFT => Some(MouseButton::Left),
        BTN_RIGHT => Some(MouseButton::Right),
        BTN_MIDDLE => Some(MouseButton::Middle),
        BTN_SIDE => Some(MouseButton::X1),
        BTN_EXTRA => Some(MouseButton::X2),
        _ => None,
    }
}

fn map_get<'a>(map: &'a [(Value, Value)], key: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.as_str() == Some(key))
        .map(|(_, v)| v)
}

fn as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Integer(i) => i.as_i64(),
        Value::F64(f) if f.is_finite() && f.fract() == 0.0 => Some(*f as i64),
        Value::F32(f) if f.is_finite() && f.fract() == 0.0 => Some(*f as i64),
        _ => None,
    }
}

fn as_string_vec(v: &Value) -> Option<Vec<String>> {
    match v {
        Value::Array(items) => items
            .iter()
            .map(|i| i.as_str().map(str::to_owned))
            .collect(),
        Value::Map(m) if m.is_empty() => Some(Vec::new()),
        _ => None,
    }
}

/// Pencerede gömülü içeriğe kalan alan (winbar ve kenarlık hariç).
fn content_pixel_size(grids: &Grids, win: WinId, cell: Size) -> Option<Size> {
    if cell.width == 0 || cell.height == 0 {
        return None;
    }
    let (grid, _) = grids
        .placements
        .iter()
        .find(|(id, p)| p.visible && p.win == Some(win) && grids.grids.contains_key(id))?;
    let rect = grids.content_rect(*grid, cell)?;
    Some(Size {
        width: rect.width as u32,
        height: rect.height as u32,
    })
}
