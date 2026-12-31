//! Neovim UI olaylarının ayrıştırılmış hali. Üreten `nvgui-nvim`, tüketen `grid`.

use crate::grid::Margins;
use crate::id::{BufId, GridId, WinId};

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// Geniş karakterin ikinci hücresi boş dizedir.
    pub text: String,
    /// `grid_line` içindeki "öncekiyle aynı" kısaltması ayrıştırıcıda çözülmüştür.
    pub hl: u64,
    pub repeat: u32,
}

/// Sahneyi etkileyen redraw olayları. Tanınmayan olay hata değildir, atlanır.
#[derive(Debug, Clone, PartialEq)]
pub enum UiOp {
    GridResize {
        grid: GridId,
        width: u32,
        height: u32,
    },
    GridLine {
        grid: GridId,
        row: u32,
        col: u32,
        cells: Vec<Cell>,
    },
    GridScroll {
        grid: GridId,
        top: u32,
        bottom: u32,
        left: u32,
        right: u32,
        rows: i32,
    },
    GridClear(GridId),
    GridDestroy(GridId),
    CursorGoto {
        grid: GridId,
        row: u32,
        col: u32,
    },
    WinPos {
        grid: GridId,
        win: WinId,
        row: u32,
        col: u32,
        width: u32,
        height: u32,
    },
    /// row/col: nvim 0.12+ `screen_row`/`screen_col`; yoksa anchor'dan hesaplanan değer.
    WinFloatPos {
        grid: GridId,
        win: WinId,
        row: u32,
        col: u32,
        z: i32,
        order: u64,
        mouse: bool,
    },
    /// Winbar ve kenarlık; değişmedikçe yeniden gelmez.
    WinMargins {
        grid: GridId,
        margins: Margins,
    },
    MsgSetPos {
        grid: GridId,
        row: u32,
        z: i32,
        order: u64,
    },
    WinHide(GridId),
    WinClose(GridId),
    DefaultColors {
        fg: u32,
        bg: u32,
        sp: u32,
    },
    HlAttr {
        id: u64,
        attr: HlAttr,
    },
    ModeInfo(Vec<ModeInfo>),
    ModeChange {
        name: String,
        index: u32,
    },
    BusyStart,
    BusyStop,
    SetTitle(String),
    /// Sahne yalnızca burada yayımlanır.
    Flush,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HlAttr {
    pub fg: Option<u32>,
    pub bg: Option<u32>,
    pub sp: Option<u32>,
    pub reverse: bool,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub undercurl: bool,
    pub strikethrough: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Block,
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModeInfo {
    pub shape: CursorShape,
    /// Hücrenin yüzdesi; 0 ise tam hücre.
    pub percentage: u32,
    pub attr_id: u64,
}

/// `lua/nvgui` köprüsünden gelen bildirimler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputConfig {
    /// Neovim tuş gösterimiyle kaçış dizileri.
    pub escape: Vec<String>,
    pub escape_timeout_ms: u64,
    pub click_to_focus: bool,
    pub ime: bool,
    /// Uygulama odaktayken de Neovim'e giden tuşlar.
    pub global_keys: Vec<String>,
}

#[derive(Clone, Default, PartialEq)]
pub struct Environment(pub Vec<(String, Option<String>)>);

impl std::fmt::Debug for Environment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(k, _)| k))
            .finish()
    }
}

impl Environment {
    pub fn apply(&self, cmd: &mut std::process::Command) {
        for (key, value) in &self.0 {
            if matches!(
                key.as_str(),
                "WAYLAND_DISPLAY" | "WAYLAND_SOCKET" | "NVGUI_CANVAS_SOCKET"
            ) {
                continue;
            }
            if let Some(v) = value {
                cmd.env(key, v);
            } else {
                cmd.env_remove(key);
            }
        }
    }
}

#[cfg(test)]
mod environment_tests {
    use super::*;

    #[test]
    fn debug_shows_only_keys_and_isolation_cannot_be_overridden() {
        let env = Environment(vec![
            ("SIR".into(), Some("cok-gizli".into())),
            ("WAYLAND_DISPLAY".into(), Some("baska".into())),
            ("HOME".into(), None),
        ]);
        let event = LuaEvent::SpawnWayland {
            buf: BufId(1),
            argv: vec!["a".into()],
            cwd: String::new(),
            env: env.clone(),
            isolated: false,
        };
        let shown = format!("{event:?} {env:#?}");
        assert!(shown.contains("SIR") && !shown.contains("cok-gizli") && !shown.contains("baska"));
        let mut cmd = std::process::Command::new("true");
        env.apply(&mut cmd);
        let applied: Vec<_> = cmd.get_envs().collect();
        assert_eq!(applied.len(), 2);
        assert!(applied.iter().all(|(k, _)| *k != "WAYLAND_DISPLAY"));
        assert!(applied.iter().any(|(k, v)| *k == "HOME" && v.is_none()));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LuaEvent {
    WinBuf {
        win: WinId,
        buf: BufId,
    },
    WinClosed(WinId),
    BufWiped(BufId),
    UiEnter {
        chan: u64,
    },
    UiLeave {
        chan: u64,
    },
    /// Aynı nvim'e başka bir nvgui bağlandı; bu GUI yerini ona bırakır.
    Replaced,
    SpawnWayland {
        buf: BufId,
        argv: Vec<String>,
        cwd: String,
        env: Environment,
        isolated: bool,
    },
    CreateCanvas {
        buf: BufId,
        argv: Vec<String>,
        cwd: String,
        env: Environment,
    },
    Restart {
        buf: BufId,
        argv: Vec<String>,
        cwd: String,
        env: Environment,
        isolated: bool,
    },
    Log {
        buf: BufId,
        request: u64,
    },
    Stats {
        request: u64,
        active: bool,
    },
    /// Sürüklemeyi üreticiye yönlendir veya o anki fare konumunu iste.
    CanvasPointer {
        buf: BufId,
        drag: bool,
        sample: Option<String>,
    },
    /// Lua eklentisi -> canvas üreticisi; içerik eklentiye aittir.
    CanvasDrag {
        buf: BufId,
        enabled: bool,
    },
    CanvasMessage {
        buf: BufId,
        data: Vec<u8>,
    },
    Viewport {
        win: WinId,
        scroll_x: f32,
        scroll_y: f32,
        zoom: f32,
        /// Kaydırma yok sayılır; görünen bölgenin ortası korunur.
        keep_center: bool,
    },
    Focus {
        buf: BufId,
    },
    /// Uygulama `to` buffer'ına taşınır; `from` son karesiyle donuk kalır. Yeni sahibi
    /// `UncoverSurface` gelene dek kendi eski karesini gösterir.
    MoveSurface {
        from: BufId,
        to: BufId,
    },
    UncoverSurface {
        buf: BufId,
    },
    /// Uygulama buffer'ındaki yerel id'yi gizli yüzey buffer'ına bağlar.
    Embed {
        app: BufId,
        id: u8,
        source: BufId,
        rows: u32,
        cols: u32,
    },
    EmbedRemove {
        app: BufId,
        id: u8,
    },
    /// `None`: durumu tersine çevir.
    Fullscreen(Option<bool>),
    /// Boş aile ya da 0 boyut: başlangıç değeri.
    Font {
        family: String,
        size: f32,
    },
    /// Yazı boyutunu değiştirir; 0 ayarlı boyuta döner.
    FontZoom(f32),
    /// `setup()` ayarlarının GUI'yi ilgilendiren kısmı.
    Config(InputConfig),
}
