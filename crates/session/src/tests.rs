use std::fs;
use std::io::{Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use nvgui_core::clipboard::{Data, Pipe};
use nvgui_core::frame::{
    AlphaMode, BufferLease, CpuFrame, DmabufFrame, DmabufImage, PixelFormat, PixelLayout,
};
use nvgui_core::geometry::{Point, Rect, Size};
use nvgui_core::id::{BufId, ImageKey, PartId, SurfaceRef};
use nvgui_core::input::{InputMode, KeyEvent, Modifiers, PlatformEvent, PointerEvent};
use nvgui_core::scene::Draw;
use nvgui_core::surface::SurfaceState;
use nvgui_core::ui::{Cell, Environment, InputConfig, LuaEvent, UiOp};
use nvgui_ipc::server::CanvasEvent;
use nvgui_nvim::{Endpoint, NvimEvent};
use nvgui_wayland::{WaylandCmd, WaylandEvent};
use rustix::process::{Pid, Signal, kill_process};

use crate::{Engine, Session, SessionConfig, SessionEvent};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);
const TIMEOUT: Duration = Duration::from_secs(20);
const OUTPUT: Size = Size {
    width: 800,
    height: 600,
};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nvgui-session-{prefix}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir oluşturulamadı");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace kökü bulunamadı")
        .to_path_buf()
}

fn triangle_bin() -> PathBuf {
    if let Ok(path) = std::env::var("CARGO_BIN_EXE_nvgui-canvas-triangle") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return p;
        }
    }
    let mut candidates = Vec::new();
    if let Ok(target_dir) = std::env::var("CARGO_TARGET_DIR") {
        candidates.push(PathBuf::from(&target_dir).join("debug/nvgui-canvas-triangle"));
        candidates.push(PathBuf::from(&target_dir).join("release/nvgui-canvas-triangle"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(deps_dir) = exe.parent()
    {
        if let Some(profile_dir) = deps_dir.parent() {
            candidates.push(profile_dir.join("nvgui-canvas-triangle"));
        }
        candidates.push(deps_dir.join("nvgui-canvas-triangle"));
    }
    candidates.push(workspace_root().join("target/debug/nvgui-canvas-triangle"));

    for c in &candidates {
        if c.is_file() {
            return c.clone();
        }
    }
    panic!(
        "nvgui-canvas-triangle binary'si bulunamadı. Önce `scripts/host cargo build -p nvgui-canvas-triangle` çalıştırın. Aranan yollar: {candidates:?}"
    );
}

/// Paralel nvim'ler aynı takas adını (`-n`) ya da durum dizinini kapışınca kaybeden hata basıp
/// ENTER bekler. Dizin önceden açılır.
fn nvim_args() -> Vec<String> {
    let state = std::env::current_exe()
        .expect("test ikilisi")
        .with_file_name("nvim-state");
    std::fs::create_dir_all(state.join("nvim/logs")).expect("durum dizini");
    let state = format!("XDG_STATE_HOME={}", state.display());
    [&state, "nvim", "--embed", "--clean", "-n"]
        .map(str::to_owned)
        .to_vec()
}

fn new_test_session(prefix: &str) -> (Session, TempDirGuard) {
    let tmp = TempDirGuard::new(prefix);
    let runtime = tmp.path().join("run");
    let mut cfg = SessionConfig::new(
        Endpoint::Embed {
            program: "env".to_owned(),
            args: nvim_args(),
        },
        OUTPUT,
        Arc::new(|| {}),
    );
    cfg.runtime_dir = Some(runtime);
    cfg.lua_dir = Some(workspace_root());
    cfg.font_size = 14.0;
    let session = Session::new_headless(cfg, wgpu::TextureFormat::Rgba8Unorm)
        .expect("headless session başlatılamadı");
    (session, tmp)
}

fn pump_until(session: &mut Session, timeout: Duration, mut pred: impl FnMut(&Session) -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        session.pump();
        if let Some(d) = session.next_deadline()
            && Instant::now() >= d
        {
            session.dispatch(SessionEvent::Timer);
        }
        if pred(session) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "zaman aşımı ({timeout:?}): koşul sağlanmadı (should_exit={}, ui_attached={}, başlık={:?})\n{}",
            session.should_exit(),
            session.is_ui_attached(),
            session.title(),
            grid_dump(session)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn grid_dump(session: &Session) -> String {
    let mut out = String::new();
    for (id, grid) in &session.published_grids().grids {
        out.push_str(&format!("[{id:?}]\n"));
        for row in grid.cells.chunks(grid.width.max(1) as usize) {
            let line: String = row.iter().map(|c| c.text.as_str()).collect();
            if !matches!(line.trim(), "" | "~") {
                out.push_str(line.trim_end());
                out.push('\n');
            }
        }
    }
    out
}

fn wait_ready_ui(session: &mut Session) {
    pump_until(session, TIMEOUT, |s| {
        s.is_ui_attached() && !s.published_grids().grids.is_empty()
    });
    // Arkada bekleyen mpv süreç ve çizim sayan testlere karışmasın.
    session.exec_lua_for_test(r#"require("nvgui").setup({ mpv = { prewarm = false } })"#);
}

fn render_rgba(session: &mut Session) -> Vec<u8> {
    let off = session
        .create_offscreen(OUTPUT)
        .expect("offscreen oluşturulamadı");
    session
        .render_offscreen(&off)
        .expect("offscreen çizilemedi");
    session.read_offscreen(&off).expect("readback başarısız")
}

fn has_grid_text(session: &Session, needle: &str) -> bool {
    for g in session.published_grids().grids.values() {
        for r in 0..g.height {
            let mut line = String::new();
            for c in 0..g.width {
                let idx = (r * g.width + c) as usize;
                if let Some(cell) = g.cells.get(idx) {
                    line.push_str(&cell.text);
                }
            }
            if line.contains(needle) {
                return true;
            }
        }
    }
    false
}

fn pixel(rgba: &[u8], x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * OUTPUT.width + x) * 4) as usize;
    [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
}

fn count_non_bg(rgba: &[u8], bg: [u8; 4], x0: u32, y0: u32, w: u32, h: u32) -> usize {
    let mut n = 0;
    for y in y0..(y0 + h).min(OUTPUT.height) {
        for x in x0..(x0 + w).min(OUTPUT.width) {
            let p = pixel(rgba, x, y);
            if p[0].abs_diff(bg[0]) > 8 || p[1].abs_diff(bg[1]) > 8 || p[2].abs_diff(bg[2]) > 8 {
                n += 1;
            }
        }
    }
    n
}

fn key_ev(
    evdev: u32,
    keysym: &str,
    text: Option<&str>,
    mods: Modifiers,
    pressed: bool,
) -> KeyEvent {
    KeyEvent {
        evdev,
        keysym: keysym.to_owned(),
        text: text.map(str::to_owned),
        modifiers: mods,
        pressed,
        repeat: false,
    }
}

fn lua_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn process_alive(pid: u32) -> bool {
    let Some(p) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return false;
    };
    !matches!(kill_process(p, Signal::TERM), Err(rustix::io::Errno::SRCH))
}

#[test]
fn ime_updates_on_change_and_reattach() {
    let (mut session, _tmp) = new_test_session("ime");
    wait_ready_ui(&mut session);
    assert_eq!(session.take_ime_update(), None);
    let config = |ime| {
        SessionEvent::Nvim(NvimEvent::Lua(LuaEvent::Config(InputConfig {
            escape: vec!["jk".into()],
            escape_timeout_ms: 300,
            click_to_focus: true,
            ime,
            global_keys: Vec::new(),
        })))
    };
    for ime in [true, false, true] {
        session.dispatch(config(ime));
        assert_eq!(session.take_ime_update(), Some(ime));
        session.dispatch(config(ime));
        assert_eq!(session.take_ime_update(), None);
    }
    session.set_output_visible(false);
    session.set_output_visible(true);
    assert_eq!(session.take_ime_update(), Some(true));
    assert_eq!(session.take_ime_update(), None);
}

#[test]
fn startup_renders_text_and_respects_flush_barrier() {
    let (mut session, _tmp) = new_test_session("startup");
    wait_ready_ui(&mut session);

    session.exec_lua_for_test(
        r#"vim.api.nvim_buf_set_lines(0, 0, -1, false, { "MERHABA_NVGUI_TEST" })"#,
    );
    pump_until(&mut session, TIMEOUT, |s| {
        has_grid_text(s, "MERHABA_NVGUI_TEST")
    });

    let rgba = render_rgba(&mut session);
    let bg = pixel(&rgba, OUTPUT.width - 2, OUTPUT.height / 2);
    let cell = session.cell_size();
    let ink = count_non_bg(&rgba, bg, 0, 0, cell.width * 20, cell.height * 2);
    assert!(ink > 20, "başlangıç metninde piksel görünmedi (ink={ink})");

    // Flush öncesi yarım redraw yayınlanmış grid'e ve sahneye sızmamalı.
    let changed = session.dispatch(SessionEvent::Nvim(NvimEvent::Redraw(vec![
        UiOp::GridLine {
            grid: nvgui_core::id::GridId(1),
            row: 0,
            col: 0,
            cells: vec![Cell {
                text: "YARIM".to_owned(),
                hl: 0,
                repeat: 1,
            }],
        },
    ])));
    assert!(!changed, "Flush öncesi redraw tetiklenmemeli");
    assert!(!has_grid_text(&session, "YARIM"));
}

#[test]
fn vsplit_tabnew_and_float_in_scene() {
    let (mut session, _tmp) = new_test_session("layout");
    wait_ready_ui(&mut session);

    session.send_command_for_test("vsplit");
    pump_until(&mut session, TIMEOUT, |s| {
        let normal_grids = s
            .scene()
            .nodes
            .iter()
            .filter(|n| matches!(n.draw, Draw::Grid { .. }) && n.z == 1)
            .count();
        normal_grids >= 2
    });

    session.exec_lua_for_test(
        r#"
        local buf = vim.api.nvim_create_buf(false, true)
        vim.api.nvim_buf_set_lines(buf, 0, -1, false, { "FLOAT_USTUNDE" })
        vim.api.nvim_open_win(buf, false, {
          relative = "editor", row = 2, col = 4, width = 20, height = 3, zindex = 50,
        })
        "#,
    );
    pump_until(&mut session, TIMEOUT, |s| {
        s.scene()
            .nodes
            .iter()
            .any(|n| matches!(n.draw, Draw::Grid { .. }) && n.z >= 50)
            && has_grid_text(s, "FLOAT_USTUNDE")
    });

    session.send_command_for_test("tabnew");
    pump_until(&mut session, TIMEOUT, |s| {
        let normal_grids = s
            .scene()
            .nodes
            .iter()
            .filter(|n| matches!(n.draw, Draw::Grid { .. }) && n.z == 1)
            .count();
        normal_grids == 1
    });
}

#[test]
fn canvas_triangle_renders_correct_corners_in_split() {
    let bin = triangle_bin();
    let (mut session, _tmp) = new_test_session("triangle");
    wait_ready_ui(&mut session);

    let cmd = format!("Nvgui canvas {}", bin.display());
    session.send_command_for_test(&cmd);

    pump_until(&mut session, TIMEOUT, |s| {
        s.scene()
            .nodes
            .iter()
            .any(|n| matches!(n.draw, Draw::Image { .. }))
    });

    // Üçgenin güncel split boyutunda çizilmesini bekle.
    let img_clip = session
        .scene()
        .nodes
        .iter()
        .find_map(|n| matches!(n.draw, Draw::Image { .. }).then_some(n.clip))
        .expect("canvas image node bulunamadı");
    let rgba = render_rgba(&mut session);

    // Üçgen kutusu içinde kırmızı (üst), yeşil (sol alt), mavi (sağ alt) baskın pikseller bulunmalı.
    let mut max_red = 0i32;
    let mut max_green = 0i32;
    let mut max_blue = 0i32;
    let (mut red_y, mut green_x, mut green_y, mut blue_x, mut blue_y) = (0, 0, 0, 0, 0);

    let x0 = img_clip.x.max(0.0) as u32;
    let y0 = img_clip.y.max(0.0) as u32;
    let x1 = (img_clip.x + img_clip.width).min(OUTPUT.width as f32) as u32;
    let y1 = (img_clip.y + img_clip.height).min(OUTPUT.height as f32) as u32;

    for y in y0..y1 {
        for x in x0..x1 {
            let [r, g, b, _] = pixel(&rgba, x, y);
            let rs = i32::from(r) - i32::from(g).max(i32::from(b));
            let gs = i32::from(g) - i32::from(r).max(i32::from(b));
            let bs = i32::from(b) - i32::from(r).max(i32::from(g));
            if rs > max_red {
                max_red = rs;
                red_y = y;
            }
            if gs > max_green {
                max_green = gs;
                green_x = x;
                green_y = y;
            }
            if bs > max_blue {
                max_blue = bs;
                blue_x = x;
                blue_y = y;
            }
        }
    }

    assert!(max_red > 150, "üst kırmızı köşe bulunamadı: {max_red}");
    assert!(
        max_green > 150,
        "sol alt yeşil köşe bulunamadı: {max_green}"
    );
    assert!(max_blue > 150, "sağ alt mavi köşe bulunamadı: {max_blue}");
    assert!(red_y < green_y && red_y < blue_y, "kırmızı üstte olmalı");
    assert!(green_x < blue_x, "yeşil solda, mavi sağda olmalı");
}

#[test]
fn canvas_two_splits_independent_zoom() {
    let bin = triangle_bin();
    let (mut session, _tmp) = new_test_session("indep-zoom");
    wait_ready_ui(&mut session);

    session.exec_lua_for_test(&format!(
        r#"
        local c = require("nvgui").canvas({{ argv = {{ {} }} }})
        vim.cmd("vsplit")
        local w2 = vim.api.nvim_get_current_win()
        c:zoom(2.0, w2)
        "#,
        lua_quote(&bin.to_string_lossy())
    ));

    pump_until(&mut session, TIMEOUT, |s| {
        let scales: Vec<f32> = s
            .scene()
            .nodes
            .iter()
            .filter_map(|n| match n.draw {
                Draw::Image { transform, .. } => Some(transform.scale),
                _ => None,
            })
            .collect();
        scales.len() == 2
            && scales.iter().any(|&sc| (sc - 1.0).abs() < 1e-3)
            && scales.iter().any(|&sc| (sc - 2.0).abs() < 1e-3)
    });
}

#[test]
fn canvas_float_on_top_and_hide_restore() {
    let bin = triangle_bin();
    let (mut session, _tmp) = new_test_session("float-hide");
    wait_ready_ui(&mut session);

    session.send_command_for_test(&format!("Nvgui canvas {}", bin.display()));
    pump_until(&mut session, TIMEOUT, |s| {
        s.scene()
            .nodes
            .iter()
            .any(|n| matches!(n.draw, Draw::Image { .. }))
    });

    session.exec_lua_for_test(
        r#"
        local buf = vim.api.nvim_create_buf(false, true)
        vim.api.nvim_buf_set_lines(buf, 0, -1, false, { "UST_FLOAT" })
        vim.api.nvim_open_win(buf, false, {
          relative = "editor", row = 1, col = 1, width = 16, height = 3, zindex = 80,
        })
        "#,
    );
    pump_until(&mut session, TIMEOUT, |s| {
        let img_z = s.scene().nodes.iter().find_map(|n| match n.draw {
            Draw::Image { .. } => Some(n.z),
            _ => None,
        });
        let float_z = s
            .scene()
            .nodes
            .iter()
            .filter_map(|n| match n.draw {
                Draw::Grid { .. } if n.z >= 50 => Some(n.z),
                _ => None,
            })
            .max();
        matches!((img_z, float_z), (Some(iz), Some(fz)) if fz > iz)
    });

    // Sekme değiştirince canvas askıya alınır ve sahneden kalkar.
    session.send_command_for_test("tabnew");
    pump_until(&mut session, TIMEOUT, |s| {
        !s.scene()
            .nodes
            .iter()
            .any(|n| matches!(n.draw, Draw::Image { .. }))
            && s.canvas_pids_for_test().iter().any(|(buf, _)| {
                s.table()
                    .surface_for_buf(*buf)
                    .and_then(|sr| s.table().entry(sr.id))
                    .is_some_and(|e| e.state == SurfaceState::Suspended)
            })
    });

    // Geri dönünce Ready olur ve sahneye geri gelir.
    session.send_command_for_test("tabprevious");
    pump_until(&mut session, TIMEOUT, |s| {
        s.scene()
            .nodes
            .iter()
            .any(|n| matches!(n.draw, Draw::Image { .. }))
            && s.canvas_pids_for_test().iter().any(|(buf, _)| {
                s.table()
                    .surface_for_buf(*buf)
                    .and_then(|sr| s.table().entry(sr.id))
                    .is_some_and(|e| e.state == SurfaceState::Ready)
            })
    });
}

#[test]
fn canvas_sigkill_keeps_session_alive_and_shows_proxy() {
    let bin = triangle_bin();
    let (mut session, _tmp) = new_test_session("sigkill");
    wait_ready_ui(&mut session);

    session.send_command_for_test(&format!("Nvgui canvas {}", bin.display()));
    pump_until(&mut session, TIMEOUT, |s| {
        s.scene()
            .nodes
            .iter()
            .any(|n| matches!(n.draw, Draw::Image { .. }))
            && !s.canvas_pids_for_test().is_empty()
    });

    let (buf, pid) = session.canvas_pids_for_test()[0];
    let raw_pid = Pid::from_raw(i32::try_from(pid).expect("pid")).expect("pid > 0");
    kill_process(raw_pid, Signal::KILL).expect("SIGKILL gönderilemedi");

    pump_until(&mut session, TIMEOUT, |s| {
        !s.should_exit()
            && !s
                .scene()
                .nodes
                .iter()
                .any(|n| matches!(n.draw, Draw::Image { .. }))
            && s.table()
                .surface_for_buf(buf)
                .and_then(|sr| s.table().entry(sr.id))
                .is_some_and(|e| e.state == SurfaceState::Disconnected)
    });

    assert!(has_grid_text(&session, "[nvgui canvas]"));
    session.exec_lua_for_test(
        r#"vim.cmd("tabnew"); vim.api.nvim_buf_set_lines(0, 0, -1, false, { "YASIYOR" })"#,
    );
    pump_until(&mut session, TIMEOUT, |s| has_grid_text(s, "YASIYOR"));
}

#[test]
fn canvas_bw_terminates_producer_process() {
    let bin = triangle_bin();
    let (mut session, _tmp) = new_test_session("bw");
    wait_ready_ui(&mut session);

    session.send_command_for_test(&format!("Nvgui canvas {}", bin.display()));
    pump_until(&mut session, TIMEOUT, |s| {
        !s.canvas_pids_for_test().is_empty()
    });

    let (_buf, pid) = session.canvas_pids_for_test()[0];
    session.send_command_for_test("bw!");

    pump_until(&mut session, TIMEOUT, |s| {
        s.active_canvas_count() == 0 && !s.has_closing_producers_for_test()
    });
    assert!(
        !process_alive(pid),
        "üretici süreç :bw! sonrası hâlâ yaşıyor: pid={pid}"
    );
}

#[test]
fn wayland_foot_visible_input_and_ctrl_backslash_escape() {
    if !Path::new("/usr/bin/foot").is_file() {
        eprintln!("foot bulunamadı, test atlanıyor");
        return;
    }

    let (mut session, tmp) = new_test_session("foot");
    wait_ready_ui(&mut session);

    let out_file = tmp.path().join("foot_in.txt");
    let script = format!(
        "IFS= read -r l; printf '%s' \"$l\" > '{}'; sleep 10",
        out_file.display()
    );
    session.exec_lua_for_test(&format!(
        r#"
        require("nvgui").spawn({{
          argv = {{ "foot", "-e", "sh", "-c", {} }},
          focus = true,
        }})
        "#,
        lua_quote(&script)
    ));

    pump_until(&mut session, TIMEOUT, |s| {
        s.mode() == InputMode::Passthrough
            && s.scene()
                .nodes
                .iter()
                .any(|n| matches!(n.draw, Draw::Image { .. }))
    });

    // foot kabuğunun stdin'i hazır olsun.
    std::thread::sleep(Duration::from_millis(250));

    // x, y, z, Enter gönder (evdev: x=45, y=21, z=44, Return=28).
    let none = Modifiers::default();
    for (evdev, sym, text) in [
        (45, "x", "x"),
        (21, "y", "y"),
        (44, "z", "z"),
        (28, "Return", "\r"),
    ] {
        session.dispatch(SessionEvent::Platform(PlatformEvent::Key(key_ev(
            evdev,
            sym,
            Some(text),
            none,
            true,
        ))));
        session.dispatch(SessionEvent::Platform(PlatformEvent::Key(key_ev(
            evdev, sym, None, none, false,
        ))));
    }

    let deadline = Instant::now() + TIMEOUT;
    loop {
        session.pump();
        if out_file.is_file()
            && fs::read_to_string(&out_file)
                .unwrap_or_default()
                .contains("xyz")
        {
            break;
        }
        assert!(Instant::now() < deadline, "foot girdi dosyasına yazmadı");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Ctrl+\ ile Neovim moduna dönülür.
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    session.dispatch(SessionEvent::Platform(PlatformEvent::Key(key_ev(
        43,
        "backslash",
        None,
        ctrl,
        true,
    ))));
    session.dispatch(SessionEvent::Platform(PlatformEvent::Key(key_ev(
        43,
        "backslash",
        None,
        none,
        false,
    ))));
    assert_eq!(session.mode(), InputMode::Neovim);

    // Ctrl+\ sonrası tuşlar Neovim'e gitmeli (foot'a değil).
    session.send_command_for_test("tabnew");
    pump_until(&mut session, TIMEOUT, |s| {
        s.scene()
            .nodes
            .iter()
            .filter(|n| matches!(n.draw, Draw::Grid { .. }) && n.z == 1)
            .count()
            == 1
    });
    for (evdev, sym, text) in [
        (23, "i", "i"),
        (49, "n", "n"),
        (47, "v", "v"),
        (23, "i", "i"),
        (50, "m", "m"),
    ] {
        session.dispatch(SessionEvent::Platform(PlatformEvent::Key(key_ev(
            evdev,
            sym,
            Some(text),
            none,
            true,
        ))));
        session.dispatch(SessionEvent::Platform(PlatformEvent::Key(key_ev(
            evdev, sym, None, none, false,
        ))));
    }
    pump_until(&mut session, TIMEOUT, |s| has_grid_text(s, "nvim"));
    assert_eq!(
        fs::read_to_string(&out_file).unwrap_or_default(),
        "xyz",
        "Ctrl+\\ sonrası tuşlar foot'a gitmemeli"
    );
}

#[test]
fn idle_does_not_request_redraw_for_one_second() {
    let (mut session, _tmp) = new_test_session("idle");
    wait_ready_ui(&mut session);

    // Açılıştaki ilk redraw'lar otursun.
    let settle = Instant::now() + Duration::from_millis(300);
    while Instant::now() < settle {
        session.pump();
        std::thread::sleep(Duration::from_millis(10));
    }

    let start = Instant::now();
    let mut redraws = 0usize;
    while start.elapsed() < Duration::from_secs(1) {
        if session.pump() {
            redraws += 1;
        }
        if let Some(d) = session.next_deadline()
            && Instant::now() >= d
            && session.dispatch(SessionEvent::Timer)
        {
            redraws += 1;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(redraws, 0, "boşta 1 saniyede {redraws} kez redraw istendi");
}

#[test]
fn close_requested_sends_confirm_qa_without_killing_dirty_buffer() {
    let (mut session, _tmp) = new_test_session("confirm-qa");
    wait_ready_ui(&mut session);

    // İstem metni sistem diline göre çevrilir; test İngilizcesini arıyor.
    session.exec_lua_for_test(r#"vim.cmd("language messages C")"#);
    session.exec_lua_for_test(r#"vim.api.nvim_buf_set_lines(0, 0, -1, false, { "KAYDEDILMEDI" })"#);
    pump_until(&mut session, TIMEOUT, |s| has_grid_text(s, "KAYDEDILMEDI"));

    session.dispatch(SessionEvent::Platform(PlatformEvent::CloseRequested));
    pump_until(&mut session, TIMEOUT, |s| {
        !s.should_exit()
            && (has_grid_text(s, "Save changes")
                || has_grid_text(s, "Cancel")
                || has_grid_text(s, "E162"))
    });
    assert!(
        !session.should_exit(),
        "kaydedilmemiş buffer varken embed öldürülmemeli"
    );

    // İstemden çıkış: 'n' ile değişiklikleri atıp confirm qa'nın temizce çıkmasını doğrula.
    session.dispatch(SessionEvent::Platform(PlatformEvent::Key(key_ev(
        49,
        "n",
        Some("n"),
        Modifiers::default(),
        true,
    ))));
    session.dispatch(SessionEvent::Platform(PlatformEvent::Key(key_ev(
        49,
        "n",
        None,
        Modifiers::default(),
        false,
    ))));
    pump_until(&mut session, TIMEOUT, Session::should_exit);
}

#[test]
fn canvas_scroll_routes_to_nvim_mouse() {
    let bin = triangle_bin();
    let (mut session, _tmp) = new_test_session("canvas-scroll");
    wait_ready_ui(&mut session);

    session.exec_lua_for_test(&format!(
        r#"
        _G.test_canvas = require("nvgui").canvas({{ argv = {{ {} }} }})
        "#,
        lua_quote(&bin.to_string_lossy())
    ));
    pump_until(&mut session, TIMEOUT, |s| {
        s.scene()
            .nodes
            .iter()
            .any(|n| matches!(n.draw, Draw::Image { .. }))
    });

    // Canvas üzerine fareyi taşı ve tekerleği aşağı çevir.
    let img_clip = session
        .scene()
        .nodes
        .iter()
        .find_map(|n| matches!(n.draw, Draw::Image { .. }).then_some(n.clip))
        .expect("image node");
    let center = Point {
        x: img_clip.x + img_clip.width * 0.5,
        y: img_clip.y + img_clip.height * 0.5,
    };
    session.dispatch(SessionEvent::Platform(PlatformEvent::Pointer(
        PointerEvent::Motion { position: center },
    )));
    session.dispatch(SessionEvent::Platform(PlatformEvent::Pointer(
        PointerEvent::Scroll { dx: 0.0, dy: 15.0 },
    )));

    // nvgui-canvas-triangle ContentSize göndermiyor ve boyutu split'e eşit olduğundan
    // scroll 0'a kırpılabilir; yine de tekerleğin düşmediğini doğrulamak için Lua'daki
    // <ScrollWheelDown> eşlemesini ve getmousepos().winid değerini kontrol et.
    let marker = _tmp.path().join("wheel.txt");
    session.exec_lua_for_test(&format!(
        r#"
        _G.wheel_hits = 0
        vim.keymap.set("n", "<ScrollWheelDown>", function()
          _G.wheel_hits = _G.wheel_hits + 1
          local w = vim.fn.getmousepos().winid
          vim.fn.writefile({{ string.format("%d:%d", _G.wheel_hits, w) }}, {})
        end, {{ buffer = _G.test_canvas.buf }})
        "#,
        lua_quote(&marker.to_string_lossy())
    ));
    let wait_map = Instant::now() + Duration::from_millis(200);
    while Instant::now() < wait_map {
        session.pump();
        std::thread::sleep(Duration::from_millis(10));
    }

    session.dispatch(SessionEvent::Platform(PlatformEvent::Pointer(
        PointerEvent::Scroll { dx: 0.0, dy: 15.0 },
    )));
    let deadline = Instant::now() + TIMEOUT;
    loop {
        session.pump();
        if marker.is_file() {
            let txt = fs::read_to_string(&marker).unwrap_or_default();
            assert!(txt.starts_with("1:"), "beklenmeyen wheel çıktısı: {txt}");
            assert!(
                !txt.trim().ends_with(":0"),
                "getmousepos().winid 0 olmamalı: {txt}"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "wheel olayı Lua eşlemesine ulaşmadı"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn spawn_after_compositor_death_fails_visibly() {
    let (mut session, _tmp) = new_test_session("olu-compositor");
    wait_ready_ui(&mut session);
    session.kill_compositor_for_test();
    session.exec_lua_for_test(r#"require("nvgui").spawn({ argv = { "foot" } })"#);
    pump_until(&mut session, TIMEOUT, |s| has_grid_text(s, "Failed"));
    assert!(!session.should_exit());
}

/// Ortam değişkeni `key=value` taşıyan canlı süreçler; sızıntı sayımı için.
fn processes_with_env(entry: &str) -> usize {
    fs::read_dir("/proc")
        .expect("/proc")
        .filter_map(Result::ok)
        .filter(|d| {
            d.file_name()
                .to_string_lossy()
                .bytes()
                .all(|b| b.is_ascii_digit())
        })
        .filter_map(|d| fs::read(d.path().join("environ")).ok())
        .filter(|env| env.split(|b| *b == 0).any(|v| v == entry.as_bytes()))
        .count()
}

fn pump_for(session: &mut Session, duration: Duration) -> usize {
    let end = Instant::now() + duration;
    let mut redraws = 0;
    while Instant::now() < end {
        redraws += usize::from(session.pump());
        if let Some(d) = session.next_deadline()
            && Instant::now() >= d
        {
            redraws += usize::from(session.dispatch(SessionEvent::Timer));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    redraws
}

fn only_surface(session: &Session) -> Option<SurfaceRef> {
    (1..100).find_map(|n| session.table().surface_for_buf(BufId(n)))
}

fn only_buf(session: &Session) -> BufId {
    (1..100)
        .map(BufId)
        .find(|b| session.table().surface_for_buf(*b).is_some())
        .expect("surface yok")
}

fn state_of(session: &Session, sref: SurfaceRef) -> Option<SurfaceState> {
    session.table().entry(sref.id).map(|e| e.state.clone())
}

#[test]
fn restart_ignores_late_events_of_previous_generation() {
    let (mut session, _tmp) = new_test_session("restart-stale");
    wait_ready_ui(&mut session);
    session.exec_lua_for_test(r#"require("nvgui").spawn({ argv = { "sleep", "30" } })"#);
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_some());
    let old = only_surface(&session).expect("ilk surface");
    let buf = only_buf(&session);

    session.exec_lua_for_test(&format!("require('nvgui').restart({})", buf.0));
    pump_until(&mut session, TIMEOUT, |s| {
        s.table().surface_for_buf(buf).is_some_and(|n| n != old)
    });
    let new = session.table().surface_for_buf(buf).expect("yeni surface");
    assert_eq!((new.id, new.generation), (old.id, old.generation + 1));

    // Ters sıra: önce yeni neslin olayı, sonra eskisinin gecikmiş kapanışı ve hatası.
    session.wayland_event_for_test(WaylandEvent::Mapped(new));
    let before = state_of(&session, new);
    session.wayland_event_for_test(WaylandEvent::Exited {
        surface: old,
        code: Some(1),
    });
    session.wayland_event_for_test(WaylandEvent::Failed(old, "eski hata".into()));
    assert_eq!(state_of(&session, new), before);
    assert!(matches!(
        state_of(&session, new),
        Some(SurfaceState::Initializing | SurfaceState::Ready | SurfaceState::Suspended)
    ));
    assert_eq!(session.active_wayland_count(), 1);
    pump_for(&mut session, Duration::from_millis(300));
    assert!(!has_grid_text(&session, "eski hata"));
}

#[test]
fn crashing_program_runs_once_per_request() {
    let (mut session, tmp) = new_test_session("restart-loop");
    wait_ready_ui(&mut session);
    let mark = tmp.path().join("kac-kez");
    session.exec_lua_for_test(&format!(
        r#"require("nvgui").spawn({{ argv = {{ "sh", "-c", 'echo x >> "$0"; echo patladim >&2; exit 7', {} }} }})"#,
        lua_quote(&mark.to_string_lossy())
    ));
    let runs = || fs::read_to_string(&mark).map_or(0, |s| s.lines().count());
    pump_until(&mut session, TIMEOUT, |s| {
        only_surface(s).is_some_and(|r| state_of(s, r) == Some(SurfaceState::Disconnected))
    });
    pump_for(&mut session, Duration::from_secs(1));
    assert_eq!(runs(), 1, "kendiliğinden yeniden denendi");
    let first = only_surface(&session).expect("surface");
    let buf = only_buf(&session);
    let log = session.reports.text(buf);
    assert!(
        log.contains("patladim") && log.contains("Çıkış kodu 7"),
        "{log}"
    );
    pump_until(&mut session, TIMEOUT, |s| {
        has_grid_text(s, "patladim") && has_grid_text(s, "Çıkış:    7")
    });

    // Aynı buffer'da `r` tuşu tek bir deneme daha yapar.
    session.exec_lua_for_test(&format!(
        "vim.api.nvim_buf_call({}, function() vim.cmd('normal r') end)",
        buf.0
    ));
    pump_until(&mut session, TIMEOUT, |s| {
        s.table().surface_for_buf(buf).is_some_and(|r| {
            r.generation == first.generation + 1
                && state_of(s, r) == Some(SurfaceState::Disconnected)
        })
    });
    pump_for(&mut session, Duration::from_millis(500));
    assert_eq!(runs(), 2);
}

fn twenty_restarts(prefix: &str, spawn: &str, mark: &str, open_sockets: usize) {
    let (mut session, _tmp) = new_test_session(prefix);
    wait_ready_ui(&mut session);
    session.exec_lua_for_test(spawn);
    pump_until(&mut session, TIMEOUT, |s| {
        only_surface(s).is_some() && processes_with_env(mark) == 1
    });
    let first = only_surface(&session).expect("surface");
    let buf = only_buf(&session);
    session.exec_lua_for_test(&format!(
        "for _ = 1, 20 do require('nvgui').restart({}) end",
        buf.0
    ));
    pump_until(&mut session, TIMEOUT, |s| {
        s.table()
            .surface_for_buf(buf)
            .is_some_and(|r| r.generation == first.generation + 20)
            && processes_with_env(mark) == 1
            && !s.has_closing_producers_for_test()
    });
    let sockets = |s: &Session| {
        let mut n = 0;
        let mut dirs = vec![s.runtime_dir().to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let kind = entry.file_type().expect("tür");
                if kind.is_dir() {
                    dirs.push(entry.path());
                } else if std::os::unix::fs::FileTypeExt::is_socket(&kind) {
                    n += 1;
                }
            }
        }
        n
    };
    // Canvas soketi üretici bağlanınca silinir; Wayland soketi yüzey boyunca durur.
    pump_until(&mut session, TIMEOUT, |s| sockets(s) == open_sockets);
    session.send_command_for_test(&format!("bwipeout! {}", buf.0));
    pump_until(&mut session, TIMEOUT, |s| {
        processes_with_env(mark) == 0 && sockets(s) == 0
    });
}

#[test]
fn twenty_fast_wayland_restarts_leak_nothing() {
    let mark = format!("NVGUI_TEST_MARK=w{}", std::process::id());
    let value = mark.split_once('=').expect("=").1;
    twenty_restarts(
        "restart-20w",
        &format!(
            r#"require("nvgui.wayland").spawn({{ argv = {{ "sleep", "40" }}, env = {{ NVGUI_TEST_MARK = "{value}" }} }})"#
        ),
        &mark,
        1,
    );
}

#[test]
fn twenty_fast_canvas_restarts_leak_nothing() {
    let mark = format!("NVGUI_TEST_MARK=c{}", std::process::id());
    let value = mark.split_once('=').expect("=").1;
    twenty_restarts(
        "restart-20c",
        &format!(
            r#"require("nvgui").canvas({{ argv = {{ {} }}, env = {{ NVGUI_TEST_MARK = "{value}" }} }})"#,
            lua_quote(&triangle_bin().to_string_lossy())
        ),
        &mark,
        0,
    );
}

#[test]
fn env_values_never_reach_ui_text_or_log_view() {
    let (mut session, _tmp) = new_test_session("env-gizli");
    wait_ready_ui(&mut session);
    const SECRET: &str = "cok-gizli-7781";
    session.exec_lua_for_test(&format!(
        r#"
        require("nvgui").setup({{ profiles = {{ gizli = {{
          argv = {{ "sh", "-c", 'echo "deger=$SIR yol=${{HOME-yok}}" >/dev/stderr; exit 3' }},
          env = {{ SIR = "{SECRET}", HOME = false }},
        }} }} }})
        vim.cmd("Nvgui run @gizli")
        "#
    ));
    pump_until(&mut session, TIMEOUT, |s| has_grid_text(s, "yol=yok"));
    let buf = only_buf(&session);
    assert!(has_grid_text(&session, "deger=***"));
    assert!(!has_grid_text(&session, SECRET));
    assert!(!session.reports.text(buf).contains(SECRET));

    session.send_command_for_test(&format!("lua require('nvgui.lifecycle').log({})", buf.0));
    pump_until(&mut session, TIMEOUT, |s| {
        has_grid_text(s, "Uygulama günlüğü")
    });
    session.exec_lua_for_test(
        "vim.api.nvim_buf_set_lines(vim.api.nvim_create_buf(false, true), 0, -1, false, {}) \
         local out = vim.inspect(require('nvgui').list()) \
         assert(out:find('sleep') == nil and out:find('7781') == nil) vim.g.liste_temiz = true",
    );
    session.send_command_for_test(
        "lua vim.api.nvim_echo({{ 'LISTE=' .. tostring(vim.g.liste_temiz) }}, false, {})",
    );
    session.send_command_for_test("Nvgui manager");
    pump_until(&mut session, TIMEOUT, |s| {
        has_grid_text(s, "Ad                  Durum")
    });
    assert!(!has_grid_text(&session, SECRET), "{}", grid_dump(&session));
}

#[test]
fn stats_cost_nothing_while_closed_and_split_hidden_surfaces() {
    let (mut session, _tmp) = new_test_session("stats");
    wait_ready_ui(&mut session);
    session.exec_lua_for_test(
        r#"
        require("nvgui").spawn({ argv = { "sleep", "30" }, placement = "current" })
        vim.cmd("tabnew")
        require("nvgui").spawn({ argv = { "sleep", "30" }, placement = "current" })
        "#,
    );
    pump_until(&mut session, TIMEOUT, |s| s.active_wayland_count() == 2);
    pump_for(&mut session, Duration::from_millis(500));
    assert_eq!(session.reports.requests, 0);
    assert!(session.reports.stats.is_none());
    assert_eq!(pump_for(&mut session, Duration::from_millis(1200)), 0);

    session.send_command_for_test("Nvgui stats");
    pump_until(&mut session, TIMEOUT, |s| {
        has_grid_text(s, "Etkin 1   Gizli 1") && s.reports.requests >= 2
    });
    assert!(
        has_grid_text(&session, "(gizli)"),
        "{}",
        grid_dump(&session)
    );

    session.send_command_for_test("Nvgui stats");
    pump_until(&mut session, TIMEOUT, |s| {
        s.reports.stats.is_none() && !has_grid_text(s, "Etkin 1")
    });
    pump_for(&mut session, Duration::from_millis(300));
    let requests = session.reports.requests;
    let redraws = pump_for(&mut session, Duration::from_millis(2300));
    assert_eq!(
        session.reports.requests, requests,
        "kapalı panel istek yapıyor"
    );
    assert_eq!(redraws, 0, "kapalı panel yeniden çizdiriyor");
}

fn orange_pixels(session: &mut Session) -> usize {
    render_rgba(session)
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 240 && p[1].abs_diff(136) < 12 && p[2] < 12)
        .count()
}

fn accepts(session: &mut Session) -> Vec<(u64, bool)> {
    std::iter::from_fn(|| session.take_data())
        .filter_map(|d| match d {
            Data::Accept(id, yes) => Some((id, yes)),
            _ => None,
        })
        .collect()
}

fn drop_list(session: &mut Session, list: &str) {
    let (read, mut write) = std::io::pipe().expect("boru");
    write.write_all(list.as_bytes()).expect("liste");
    drop(write);
    session.desktop_data(Data::Drop(OwnedFd::from(read).into()));
}

#[test]
fn file_drag_highlights_the_target_window_and_opens_there() {
    let (mut session, tmp) = new_test_session("drag");
    wait_ready_ui(&mut session);
    let marker = tmp.path().join("durum");
    session.exec_lua_for_test(&format!(
        "vim.cmd('vsplit') vim.cmd('wincmd l') vim.api.nvim_buf_set_lines(0,0,-1,false,{{'SAG'}}) \
         vim.cmd('enew') vim.cmd('wincmd h') vim.fn.writefile({{}}, {})",
        lua_path(&marker)
    ));
    pump_until(&mut session, TIMEOUT, |s| {
        marker.exists() && s.published_grids().placements.len() >= 2
    });
    // Ölçek 1: fiziksel ve mantıksal nokta aynı.
    let right = Point {
        x: OUTPUT.width as f32 * 0.75,
        y: 100.0,
    };
    let outside = Point {
        x: 10.0,
        y: OUTPUT.height as f32 - 2.0,
    };
    assert_eq!(orange_pixels(&mut session), 0);

    session.desktop_data(Data::Drag(1, right));
    assert_eq!(accepts(&mut session), [(1, true)]);
    assert!(orange_pixels(&mut session) > 200, "hedef vurgulanmadı");
    session.desktop_data(Data::Leave);
    assert_eq!(orange_pixels(&mut session), 0, "iptalde vurgu kalmaz");
    session.desktop_data(Data::Drag(2, right));
    session.desktop_data(Data::Drag(3, outside));
    assert_eq!(accepts(&mut session), [(2, true), (3, false)]);
    assert_eq!(orange_pixels(&mut session), 0);

    let file = tmp.path().join("bırakılan ğ.txt");
    fs::write(&file, "BIRAKILAN-İÇERİK\n").expect("dosya");
    let uri = format!(
        "file://{}\r\n",
        file.display()
            .to_string()
            .bytes()
            .map(|b| if b.is_ascii_alphanumeric() || b"/-._".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            })
            .collect::<String>()
    );
    session.desktop_data(Data::Drag(4, right));
    drop_list(&mut session, &uri);
    assert_eq!(orange_pixels(&mut session), 0);
    let result = tmp.path().join("sonuc");
    pump_until(&mut session, TIMEOUT, |s| {
        has_grid_text(s, "BIRAKILAN-İÇERİK")
    });
    session.exec_lua_for_test(&format!(
        "local w = vim.fn.win_getid(vim.fn.winnr('$')) \
         vim.fn.writefile({{vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(w)), tostring(vim.api.nvim_get_current_win()==w)}}, {})",
        lua_path(&result)
    ));
    pump_until(&mut session, TIMEOUT, |_| {
        fs::read_to_string(&result).is_ok_and(|s| s.lines().count() == 2)
    });
    let got = fs::read_to_string(&result).expect("sonuç");
    assert_eq!(got, format!("{}\ntrue\n", file.display()), "sağ pencere");

    // Bozuk liste açılmaz, vurgu da kalmaz.
    session.desktop_data(Data::Drag(5, right));
    drop_list(&mut session, "file:///a%00b\r\n");
    pump_until(&mut session, TIMEOUT, |s| {
        has_grid_text(s, "geçersiz dosya")
    });
    assert_eq!(orange_pixels(&mut session), 0);
}

#[test]
fn neovim_register_and_desktop_clipboard_round_trip() {
    let (mut session, tmp) = new_test_session("clip");
    wait_ready_ui(&mut session);
    let result = tmp.path().join("sonuc");
    let ready = tmp.path().join("hazir");
    session.exec_lua_for_test(&format!(
        "vim.wait(5000, function() return vim.g.clipboard ~= nil end) \
         vim.fn.writefile({{vim.g.clipboard.name}}, {})",
        lua_path(&ready)
    ));
    pump_until(&mut session, TIMEOUT, |_| ready.exists());

    // Neovim `"+y` -> masaüstü.
    session.exec_lua_for_test("vim.fn.setreg('+', {'çay ğ 🙂', 'iki'}, 'V')");
    let mut offered = None;
    let deadline = Instant::now() + TIMEOUT;
    while offered.is_none() {
        session.pump();
        while let Some(d) = session.take_data() {
            if let Data::Offer(id, mimes) = d {
                offered = Some((id, mimes));
            }
        }
        assert!(Instant::now() < deadline, "pano bildirilmedi");
        std::thread::sleep(Duration::from_millis(10));
    }
    let (id, mimes) = offered.expect("teklif");
    assert!(mimes.iter().any(|m| m == "text/plain;charset=utf-8"));
    let (mut read, write) = std::io::pipe().expect("boru");
    session.desktop_data(Data::Read(
        id,
        "text/plain".into(),
        OwnedFd::from(write).into(),
    ));
    let mut got = String::new();
    read.read_to_string(&mut got).expect("içerik");
    assert_eq!(got, "çay ğ 🙂\niki\n");

    // Masaüstü -> Neovim: içerik ancak yapıştırınca istenir.
    session.desktop_data(Data::Offer(7, vec!["UTF8_STRING".into()]));
    assert!(session.take_data().is_none(), "yankı yok, erken okuma yok");
    for answer in [true, false] {
        let _ = fs::remove_file(&result);
        session.exec_lua_for_test(&format!(
            "vim.fn.writefile({{vim.fn.getreg('+')}}, {}, 'b')",
            lua_path(&result)
        ));
        let mut held = Vec::new();
        let start = Instant::now();
        while fs::read(&result).map_or(true, |b| b.is_empty()) {
            session.pump();
            while let Some(d) = session.take_data() {
                let Data::Read(7, mime, Pipe(Some(fd))) = d else {
                    panic!("beklenmeyen: {d:?}");
                };
                assert_eq!(mime, "UTF8_STRING");
                if answer {
                    std::fs::File::from(fd.try_clone().expect("fd"))
                        .write_all("masaüstü metni".as_bytes())
                        .expect("yaz");
                } else {
                    // Takılı kaynak: boru açık kalır, yanıt gelmez.
                    held.push(fd);
                }
            }
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "Neovim kilitlendi"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let got = fs::read_to_string(&result).expect("sonuç");
        if answer {
            assert_eq!(got, "masaüstü metni");
        } else {
            // writefile satır sonunu NUL yazar.
            assert_eq!(
                got.replace('\0', "\n"),
                "çay ğ 🙂\niki\n",
                "son bilinen değer"
            );
        }
    }
}

fn lua_path(path: &Path) -> String {
    lua_quote(path.to_str().expect("UTF-8 yol"))
}

fn test_cpu_frame(owner: SurfaceRef, seq: u64, valid: bool) -> CpuFrame {
    let layout = PixelLayout {
        width: 2,
        height: 2,
        stride: 8,
        format: PixelFormat::Rgba8,
        alpha: AlphaMode::Premultiplied,
    };
    let pixels: Arc<[u8]> = if valid {
        Arc::from(vec![255u8; 16])
    } else {
        Arc::from(Vec::new())
    };
    CpuFrame {
        key: ImageKey {
            owner,
            part: PartId(0),
        },
        seq,
        layout,
        pixels,
        damage: Vec::new(),
    }
}

fn test_dmabuf_frame(owner: SurfaceRef, seq: u64) -> (DmabufFrame, Arc<AtomicBool>) {
    let file = fs::File::open("/dev/null").expect("/dev/null açılamadı");
    let released = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&released);
    let frame = DmabufFrame {
        key: ImageKey {
            owner,
            part: PartId(0),
        },
        seq,
        image: DmabufImage {
            layout: PixelLayout {
                width: 2,
                height: 2,
                stride: 8,
                format: PixelFormat::Bgra8,
                alpha: AlphaMode::Premultiplied,
            },
            fd: Arc::new(OwnedFd::from(file)),
            offset: 0,
            modifier: 0,
        },
        lease: BufferLease::new(move || flag.store(true, Ordering::SeqCst)),
    };
    (frame, released)
}

#[test]
fn late_wayland_events_after_exited_and_failed_are_ignored() {
    let (mut session, _tmp) = new_test_session("rs1-wayland");
    wait_ready_ui(&mut session);

    // 1) Normal çıkış (Exited -> Disconnected) sonrasında gelen Layout/Frame/Dmabuf yok sayılır.
    session.exec_lua_for_test(r#"require("nvgui").spawn({ argv = { "sh", "-c", "exit 0" } })"#);
    pump_until(&mut session, TIMEOUT, |s| {
        only_surface(s).is_some_and(|r| {
            state_of(s, r) == Some(SurfaceState::Disconnected) && s.active_wayland_count() == 0
        })
    });
    let sref = only_surface(&session).expect("ilk surface");
    let buf = only_buf(&session);
    assert!(session.table().is_current(sref));
    let key = ImageKey {
        owner: sref,
        part: PartId(0),
    };
    let log_before = session.reports.text(buf);
    assert_eq!(session.stats_surface_fps_for_test(buf), Some(0));

    session.wayland_event_for_test(WaylandEvent::Layout(
        sref,
        vec![(
            PartId(0),
            Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
        )],
    ));
    session.wayland_event_for_test(WaylandEvent::Frame(test_cpu_frame(sref, 10, true)));
    session.wayland_event_for_test(WaylandEvent::Frame(test_cpu_frame(sref, 11, false)));
    let (dmabuf, released) = test_dmabuf_frame(sref, 12);
    session.wayland_event_for_test(WaylandEvent::Dmabuf(dmabuf));

    assert!(session.parts_for_test(sref.id).is_none());
    assert!(session.image_size_for_test(&key).is_none());
    assert!(released.load(Ordering::SeqCst));
    assert_eq!(state_of(&session, sref), Some(SurfaceState::Disconnected));
    assert_eq!(session.active_wayland_count(), 0);
    assert_eq!(session.stats_surface_fps_for_test(buf), Some(0));
    assert_eq!(session.reports.text(buf), log_before);

    session.send_command_for_test(&format!("bwipeout! {}", buf.0));
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_none());

    // 2) Failed sonrasında gelen Layout/Frame/Dmabuf yok sayılır.
    session.exec_lua_for_test(
        r#"require("nvgui").spawn({ argv = { "/nvgui-olmayan-program-rs1" } })"#,
    );
    pump_until(&mut session, TIMEOUT, |s| {
        only_surface(s).is_some_and(|r| {
            matches!(state_of(s, r), Some(SurfaceState::Failed(_))) && s.active_wayland_count() == 0
        })
    });
    let sref = only_surface(&session).expect("ikinci surface");
    let buf = only_buf(&session);
    assert!(session.table().is_current(sref));
    let failed_state = state_of(&session, sref);
    let key = ImageKey {
        owner: sref,
        part: PartId(0),
    };
    let log_before = session.reports.text(buf);
    assert_eq!(session.stats_surface_fps_for_test(buf), Some(0));

    session.wayland_event_for_test(WaylandEvent::Layout(
        sref,
        vec![(
            PartId(0),
            Rect {
                x: 0.0,
                y: 0.0,
                width: 12.0,
                height: 12.0,
            },
        )],
    ));
    session.wayland_event_for_test(WaylandEvent::Frame(test_cpu_frame(sref, 20, true)));
    session.wayland_event_for_test(WaylandEvent::Frame(test_cpu_frame(sref, 21, false)));
    let (dmabuf, released) = test_dmabuf_frame(sref, 22);
    session.wayland_event_for_test(WaylandEvent::Dmabuf(dmabuf));

    assert!(session.parts_for_test(sref.id).is_none());
    assert!(session.image_size_for_test(&key).is_none());
    assert!(released.load(Ordering::SeqCst));
    assert_eq!(state_of(&session, sref), failed_state);
    assert_eq!(session.active_wayland_count(), 0);
    assert_eq!(session.stats_surface_fps_for_test(buf), Some(0));
    assert_eq!(session.reports.text(buf), log_before);
}

#[test]
fn late_canvas_frame_after_disconnected_and_failed_are_ignored() {
    let (mut session, _tmp) = new_test_session("rs1-canvas");
    wait_ready_ui(&mut session);
    // Kapanan üreticinin kendi stderr satırı günlük karşılaştırmasına karışmasın.
    const QUIET: &str = r#"'exec "$0" >/dev/null 2>&1'"#;
    let bin = lua_quote(&triangle_bin().to_string_lossy());

    // 1) Disconnected sonrası geç kalan CanvasEvent::Frame yok sayılır.
    session.exec_lua_for_test(&format!(
        r#"require("nvgui").canvas({{ argv = {{ "sh", "-c", {QUIET}, {bin} }} }})"#
    ));
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_some());
    let sref = only_surface(&session).expect("ilk canvas");
    let buf = only_buf(&session);
    session.canvas_event_for_test(CanvasEvent::Disconnected(sref));
    assert!(session.table().is_current(sref));
    assert_eq!(state_of(&session, sref), Some(SurfaceState::Disconnected));
    assert_eq!(session.active_canvas_count(), 0);
    let key = ImageKey {
        owner: sref,
        part: PartId(0),
    };
    let log_before = session.reports.text(buf);
    assert_eq!(session.stats_surface_fps_for_test(buf), Some(0));

    session.canvas_event_for_test(CanvasEvent::Frame(test_cpu_frame(sref, 100, true)));
    session.canvas_event_for_test(CanvasEvent::Frame(test_cpu_frame(sref, 101, false)));

    assert!(session.image_size_for_test(&key).is_none());
    assert_eq!(state_of(&session, sref), Some(SurfaceState::Disconnected));
    assert_eq!(session.active_canvas_count(), 0);
    assert_eq!(session.stats_surface_fps_for_test(buf), Some(0));
    assert_eq!(session.reports.text(buf), log_before);

    pump_until(&mut session, TIMEOUT, |s| {
        !s.has_closing_producers_for_test()
    });
    session.send_command_for_test(&format!("bwipeout! {}", buf.0));
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_none());

    // 2) Failed sonrası geç kalan CanvasEvent::Frame yok sayılır.
    session.exec_lua_for_test(&format!(
        r#"require("nvgui").canvas({{ argv = {{ "sh", "-c", {QUIET}, {bin} }} }})"#
    ));
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_some());
    let sref = only_surface(&session).expect("ikinci canvas");
    let buf = only_buf(&session);
    let err = "canvas hata".to_owned();
    session.canvas_event_for_test(CanvasEvent::Failed(sref, err.clone()));
    assert!(session.table().is_current(sref));
    assert_eq!(
        state_of(&session, sref),
        Some(SurfaceState::Failed(err.clone()))
    );
    assert_eq!(session.active_canvas_count(), 0);
    let key = ImageKey {
        owner: sref,
        part: PartId(0),
    };
    let log_before = session.reports.text(buf);
    assert_eq!(session.stats_surface_fps_for_test(buf), Some(0));

    session.canvas_event_for_test(CanvasEvent::Frame(test_cpu_frame(sref, 200, true)));
    session.canvas_event_for_test(CanvasEvent::Frame(test_cpu_frame(sref, 201, false)));

    assert!(session.image_size_for_test(&key).is_none());
    assert_eq!(state_of(&session, sref), Some(SurfaceState::Failed(err)));
    assert_eq!(session.active_canvas_count(), 0);
    assert_eq!(session.stats_surface_fps_for_test(buf), Some(0));
    assert_eq!(session.reports.text(buf), log_before);

    pump_until(&mut session, TIMEOUT, |s| {
        !s.has_closing_producers_for_test()
    });
    session.send_command_for_test(&format!("bwipeout! {}", buf.0));
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_none());
}

#[test]
fn restart_sends_terminate_and_bwipeout_sends_close() {
    let (mut session, _tmp) = new_test_session("rs3-terminate");
    wait_ready_ui(&mut session);
    session.exec_lua_for_test(r#"require("nvgui").spawn({ argv = { "sleep", "30" } })"#);
    pump_until(&mut session, TIMEOUT, |s| {
        only_surface(s).is_some() && s.active_wayland_count() == 1
    });
    let old = only_surface(&session).expect("ilk surface");
    let buf = only_buf(&session);
    session.take_stop_wayland_cmds_for_test();

    session.exec_lua_for_test(&format!("require('nvgui').restart({})", buf.0));
    pump_until(&mut session, TIMEOUT, |s| {
        s.table().surface_for_buf(buf).is_some_and(|n| n != old)
    });
    let new = session.table().surface_for_buf(buf).expect("yeni surface");
    let restart_cmds = session.take_stop_wayland_cmds_for_test();
    assert!(
        restart_cmds
            .iter()
            .any(|c| matches!(c, WaylandCmd::Terminate(s) if *s == old)),
        "restart Terminate göndermedi: {restart_cmds:?}"
    );
    assert!(
        !restart_cmds
            .iter()
            .any(|c| matches!(c, WaylandCmd::Close(s) if *s == old)),
        "restart Close gönderdi: {restart_cmds:?}"
    );

    session.send_command_for_test(&format!("bwipeout! {}", buf.0));
    pump_until(&mut session, TIMEOUT, |s| {
        s.table().surface_for_buf(buf).is_none()
    });
    let close_cmds = session.take_stop_wayland_cmds_for_test();
    assert!(
        close_cmds
            .iter()
            .any(|c| matches!(c, WaylandCmd::Close(s) if *s == new)),
        "bwipeout Close göndermedi: {close_cmds:?}"
    );
    assert!(
        !close_cmds
            .iter()
            .any(|c| matches!(c, WaylandCmd::Terminate(s) if *s == new)),
        "bwipeout Terminate gönderdi: {close_cmds:?}"
    );
}

/// Tohumlu rastgele redraw/eşleme/boyut akışı gerçek `Session` ve renderer'dan geçer:
/// yüzen pencere, `grid_destroy`, `win_hide` hangi sırada gelirse gelsin panik yok.
#[test]
fn random_ui_ops_render_without_panic() {
    use nvgui_core::grid::Margins;
    use nvgui_core::id::{BufId, GridId, WinId};

    let (mut session, _tmp) = new_test_session("random-ops");
    let target = session.create_offscreen(OUTPUT).expect("offscreen");
    let mut state = 0x2026_1229_u64;
    let mut below = move |n: u64| {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16) % n
    };
    let texts = ["a", " ", "", "漢", "😀", "e\u{301}", "👨‍👩‍👧", "─", "█", "ﷺ"];
    let started = Instant::now();
    for step in 0..6000 {
        let grid = GridId(below(6) + 1);
        let win = WinId(1000 + below(5) as i64);
        let far = |v: u64| {
            if v.is_multiple_of(29) {
                u32::MAX
            } else {
                (v % 60) as u32
            }
        };
        let (row, col) = (far(below(1000)), far(below(1000)));
        let op = match below(14) {
            0 => UiOp::GridResize {
                grid,
                width: below(90) as u32,
                height: below(40) as u32,
            },
            1 | 2 => UiOp::GridLine {
                grid,
                row: below(40) as u32,
                col: below(90) as u32,
                cells: (0..below(8))
                    .map(|_| Cell {
                        text: texts[below(texts.len() as u64) as usize].to_owned(),
                        hl: below(4),
                        repeat: below(20) as u32,
                    })
                    .collect(),
            },
            3 => UiOp::GridScroll {
                grid,
                top: below(20) as u32,
                bottom: below(40) as u32,
                left: below(40) as u32,
                right: below(90) as u32,
                rows: below(21) as i32 - 10,
            },
            4 => UiOp::GridDestroy(grid),
            5 => UiOp::CursorGoto {
                grid,
                row: below(40) as u32,
                col: below(90) as u32,
            },
            6 => UiOp::WinPos {
                grid,
                win,
                row,
                col,
                width: 10,
                height: 5,
            },
            7 => UiOp::WinFloatPos {
                grid,
                win,
                row,
                col,
                z: far(below(1000)) as i32,
                order: below(9),
                mouse: below(2) == 0,
            },
            8 => UiOp::MsgSetPos {
                grid,
                row,
                z: 200,
                order: below(9),
            },
            9 => UiOp::WinHide(grid),
            10 => UiOp::WinClose(grid),
            11 => UiOp::WinMargins {
                grid,
                margins: Margins {
                    top: far(below(1000)),
                    bottom: below(3) as u32,
                    left: below(3) as u32,
                    right: far(below(1000)),
                },
            },
            _ => UiOp::Flush,
        };
        let flush = op == UiOp::Flush;
        session.dispatch(SessionEvent::Nvim(NvimEvent::Redraw(vec![op])));
        match below(40) {
            0 => {
                let buf = BufId(below(4) as i64);
                let ev = LuaEvent::WinBuf { win, buf };
                session.dispatch(SessionEvent::Nvim(NvimEvent::Lua(ev)));
            }
            1 => {
                let ev = LuaEvent::WinClosed(win);
                session.dispatch(SessionEvent::Nvim(NvimEvent::Lua(ev)));
            }
            2 => {
                let ev = LuaEvent::BufWiped(BufId(below(4) as i64));
                session.dispatch(SessionEvent::Nvim(NvimEvent::Lua(ev)));
            }
            3 if step % 5 == 0 => {
                let sizes = [(0, 0), (1, 1), (13, 900), (800, 1), (800, 600)];
                let (width, height) = sizes[below(sizes.len() as u64) as usize];
                session.dispatch(SessionEvent::Platform(PlatformEvent::Resize {
                    size: Size { width, height },
                    scale: 1.0,
                }));
            }
            4 => {
                let position = Point {
                    x: below(900) as f32 - 50.0,
                    y: below(700) as f32 - 50.0,
                };
                session.dispatch(SessionEvent::Platform(PlatformEvent::Pointer(
                    PointerEvent::Motion { position },
                )));
            }
            _ => {}
        }
        if flush {
            session.render_offscreen(&target).expect("çizim");
        }
        assert!(
            started.elapsed() < Duration::from_secs(45),
            "adım {step}: takıldı"
        );
    }
}

#[test]
fn moved_surface_leaves_still_frame_and_waits_for_uncover() {
    let (mut session, _tmp) = new_test_session("tasima");
    wait_ready_ui(&mut session);
    session.exec_lua_for_test(
        r#"local w = require("nvgui.wayland")
        w.spawn({ argv = { "sleep", "30" } })
        w.spawn({ argv = { "sleep", "30" }, deferred = true })"#,
    );
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_some());
    let live = only_surface(&session).expect("uygulama");
    let from = only_buf(&session);
    let to = BufId(from.0 + 1);
    let root = |owner| ImageKey {
        owner,
        part: PartId(0),
    };
    let layout = |owner| {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 2.0,
            height: 2.0,
        };
        WaylandEvent::Layout(owner, vec![(PartId(0), rect)])
    };
    session.wayland_event_for_test(layout(live));
    session.wayland_event_for_test(WaylandEvent::Frame(test_cpu_frame(live, 1, true)));

    session.lua_event_for_test(LuaEvent::MoveSurface { from, to });
    let still = session.table().surface_for_buf(from).expect("donuk");
    assert_ne!(still, live);
    assert_eq!(session.table().surface_for_buf(to), Some(live));
    assert!(session.image_size_for_test(&root(still)).is_some());
    assert!(session.parts_for_test(still.id).is_some());
    assert!(session.image_size_for_test(&root(live)).is_none());

    // İlk kare örtünün arkasında kalır; yerleşim yeniden bildirilmese de örtü kalkar.
    session.lua_event_for_test(LuaEvent::UncoverSurface { buf: to });
    assert!(session.image_size_for_test(&root(live)).is_none());
    session.wayland_event_for_test(WaylandEvent::Frame(test_cpu_frame(live, 2, true)));
    assert!(session.image_size_for_test(&root(live)).is_some());
    assert!(session.parts_for_test(live.id).is_some());

    // Geri dönüş: donuk kare, yeni kare hazır olana dek durur.
    session.lua_event_for_test(LuaEvent::MoveSurface { from: to, to: from });
    assert!(session.image_size_for_test(&root(live)).is_some());
    session.wayland_event_for_test(WaylandEvent::Frame(test_cpu_frame(live, 3, true)));
    session.lua_event_for_test(LuaEvent::UncoverSurface { buf: from });
    assert_eq!(session.table().surface_for_buf(from), Some(live));
    assert!(session.image_size_for_test(&root(live)).is_some());

    // Donuk buffer ve taşınan uygulama kapanınca görüntü kalmaz.
    let still = session.table().surface_for_buf(to).expect("donuk");
    session.lua_event_for_test(LuaEvent::BufWiped(to));
    session.lua_event_for_test(LuaEvent::BufWiped(from));
    assert!(session.image_size_for_test(&root(still)).is_none());
    assert!(session.image_size_for_test(&root(live)).is_none());
    assert_eq!(session.active_wayland_count(), 0);
}

fn connect_v2_canvas(
    socket_path: &Path,
) -> (std::os::unix::net::UnixStream, nvgui_ipc::wire::FrameReader) {
    use nvgui_ipc::canvas::{ToProducer, ToServer};
    use nvgui_ipc::wire::{
        FrameReader, decode_to_producer, encode_to_server, expect_no_fds, send_frame,
    };

    let stream = std::os::unix::net::UnixStream::connect(socket_path)
        .expect("canvas soketine bağlanılamadı");
    let hello = encode_to_server(&ToServer::Hello {
        version: nvgui_ipc::CANVAS_INPUT_VERSION,
    })
    .expect("hello kodlanamadı");
    send_frame(&stream, &hello, &[]).expect("hello gönderilemedi");
    let mut reader = FrameReader::new();
    let raw = reader
        .recv_with_timeout(&stream, Some(TIMEOUT))
        .expect("welcome okunamadı")
        .expect("welcome zaman aşımı");
    let payload = expect_no_fds(raw).expect("welcome FD taşımamalı");
    assert!(matches!(
        decode_to_producer(&payload).expect("welcome çözülemedi"),
        ToProducer::Welcome { .. }
    ));
    (stream, reader)
}

fn recv_producer_msg(
    stream: &std::os::unix::net::UnixStream,
    reader: &mut nvgui_ipc::wire::FrameReader,
    timeout: Duration,
) -> Option<nvgui_ipc::canvas::ToProducer> {
    let raw = reader.recv_with_timeout(stream, Some(timeout)).ok()??;
    let payload = nvgui_ipc::wire::expect_no_fds(raw).ok()?;
    nvgui_ipc::wire::decode_to_producer(&payload).ok()
}

#[test]
fn canvas_pump_stops_on_repeated_frame_and_event_cap() {
    let tmp = TempDirGuard::new("rs3-pump-limit");
    let waker_hits = Arc::new(AtomicUsize::new(0));
    let waker_flag = Arc::clone(&waker_hits);
    let mut cfg = SessionConfig::new(
        Endpoint::Embed {
            program: "env".to_owned(),
            args: nvim_args(),
        },
        OUTPUT,
        Arc::new(move || {
            waker_flag.fetch_add(1, Ordering::SeqCst);
        }),
    );
    cfg.runtime_dir = Some(tmp.path().join("run"));
    cfg.lua_dir = Some(workspace_root());
    cfg.font_size = 14.0;
    let mut session = Session::new_headless(cfg, wgpu::TextureFormat::Rgba8Unorm)
        .expect("headless session başlatılamadı");
    wait_ready_ui(&mut session);

    session.exec_lua_for_test(r#"require("nvgui").canvas({ argv = { "sleep", "30" } })"#);
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_some());
    let sref = only_surface(&session).expect("canvas");
    let buf = only_buf(&session);

    // Sayaca Neovim olayları da eklenebilir; bu yüzden yalnız alt sınıra bakılır.
    let mut single = Some(CanvasEvent::Frame(test_cpu_frame(sref, 1, true)));
    let mut served = 0usize;
    let redraw = session.pump_canvas_for_test(|| {
        let ev = single.take()?;
        served += 1;
        Some(ev)
    });
    assert!(redraw);
    assert_eq!(served, 1);

    // Aynı yüzeyden sürekli kare gelince 2. karede durur, redraw_needed=true ve waker çağrılır.
    waker_hits.store(0, Ordering::SeqCst);
    let mut seq = 10u64;
    let mut served = 0usize;
    let redraw = session.pump_canvas_for_test(|| {
        seq += 1;
        served += 1;
        Some(CanvasEvent::Frame(test_cpu_frame(sref, seq, true)))
    });
    assert!(redraw);
    assert_eq!(served, 2);
    assert!(waker_hits.load(Ordering::SeqCst) >= 1);

    // Kare dışı olay yağmurunda toplam üst sınırda (256) durur ve waker çağrılır.
    waker_hits.store(0, Ordering::SeqCst);
    let stale = SurfaceRef {
        id: sref.id,
        generation: sref.generation + 1,
    };
    let mut served = 0usize;
    let redraw = session.pump_canvas_for_test(|| {
        served += 1;
        Some(CanvasEvent::Message(stale, Vec::new()))
    });
    assert!(redraw);
    assert_eq!(served, 256);
    assert!(waker_hits.load(Ordering::SeqCst) >= 1);

    session.send_command_for_test(&format!("bwipeout! {}", buf.0));
    pump_until(&mut session, TIMEOUT, |s| {
        only_surface(s).is_none()
            && !s.has_closing_producers_for_test()
            && !s.has_pending_disconnects_for_test()
    });
}

#[test]
fn finish_canvas_surface_is_nonblocking_and_reports_delayed_exit_code() {
    let (mut session, tmp) = new_test_session("rs4-exit-code");
    wait_ready_ui(&mut session);

    // (a) Failed: uyumadan döner ve süreci closing_producers'a taşır.
    session.exec_lua_for_test(r#"require("nvgui").canvas({ argv = { "sleep", "30" } })"#);
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_some());
    let sref = only_surface(&session).expect("ilk canvas");
    let buf = only_buf(&session);
    let started = Instant::now();
    session.canvas_event_for_test(CanvasEvent::Failed(sref, "boom".to_owned()));
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(20),
        "Failed dalı blokladı: {elapsed:?}"
    );
    assert_eq!(
        state_of(&session, sref),
        Some(SurfaceState::Failed("boom".to_owned()))
    );
    assert!(session.has_closing_producers_for_test());
    assert!(!session.has_pending_disconnects_for_test());
    assert!(session.next_deadline().is_some());

    session.send_command_for_test(&format!("bwipeout! {}", buf.0));
    pump_until(&mut session, TIMEOUT, |s| {
        only_surface(s).is_none()
            && !s.has_closing_producers_for_test()
            && !s.has_pending_disconnects_for_test()
    });

    // (b) Disconnected: uyumadan döner; çıkış kodu 7 kısa süre sonra update olmadan Lua'ya ulaşır.
    let go_file = tmp.path().join("go-exit");
    let result_file = tmp.path().join("disconnected.txt");
    session.exec_lua_for_test(&format!(
        r#"
        local out = {}
        local orig = require("nvgui")._on_state
        require("nvgui")._on_state = function(buf, state, info)
          if state == "Disconnected" then
            local f = io.open(out, "a")
            if f then
              f:write(string.format(
                "buf=%s state=%s exited=%s code=%s update=%s\n",
                tostring(buf),
                tostring(state),
                tostring(info and info.exited),
                tostring(info and info.code),
                tostring(info and info.update)
              ))
              f:close()
            end
          end
          return orig(buf, state, info)
        end
        require("nvgui").canvas({{
          argv = {{
            "sh", "-c",
            "while [ ! -e \"$1\" ]; do sleep 0.005; done; sleep 0.015; exit 7",
            "_", {}
          }}
        }})
        "#,
        lua_quote(&result_file.to_string_lossy()),
        lua_quote(&go_file.to_string_lossy()),
    ));
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_some());
    let sref = only_surface(&session).expect("ikinci canvas");
    let buf = only_buf(&session);

    let started = Instant::now();
    session.canvas_event_for_test(CanvasEvent::Disconnected(sref));
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(20),
        "Disconnected dalı blokladı: {elapsed:?}"
    );
    assert_eq!(state_of(&session, sref), Some(SurfaceState::Disconnected));
    assert!(session.has_pending_disconnects_for_test());
    assert!(session.next_deadline().is_some());

    fs::write(&go_file, b"").expect("go dosyası yazılamadı");
    pump_until(&mut session, TIMEOUT, |_| {
        fs::read_to_string(&result_file).is_ok_and(|s| s.contains('\n'))
    });
    let content = fs::read_to_string(&result_file).expect("sonuç okunamadı");
    let lines: Vec<&str> = content.lines().collect();
    assert_eq!(lines.len(), 1, "beklenmeyen bildirimler: {content:?}");
    assert_eq!(
        lines[0],
        format!(
            "buf={} state=Disconnected exited=true code=7 update=nil",
            buf.0
        )
    );
    assert!(!session.has_pending_disconnects_for_test());
    assert!(!session.has_closing_producers_for_test());

    session.send_command_for_test(&format!("bwipeout! {}", buf.0));
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_none());
}

#[test]
fn v2_canvas_focused_before_connect_receives_focus_true() {
    use nvgui_ipc::canvas::ToProducer;

    let (mut session, _tmp) = new_test_session("rs6-focus");
    wait_ready_ui(&mut session);
    session.exec_lua_for_test(r#"require("nvgui").canvas({ argv = { "sleep", "30" } })"#);
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_some());
    let sref = only_surface(&session).expect("canvas");
    let buf = only_buf(&session);

    // Üretici bağlanmadan önce passthrough odağını ver.
    session.dispatch(SessionEvent::Nvim(NvimEvent::Lua(LuaEvent::Focus { buf })));
    let sock_path = session
        .runtime_dir()
        .join(format!("c{}-{}.sock", sref.id.0, sref.generation));
    let (stream, mut reader) = connect_v2_canvas(&sock_path);

    let deadline = Instant::now() + TIMEOUT;
    let mut got_focus = false;
    while Instant::now() < deadline {
        session.pump();
        if matches!(
            recv_producer_msg(&stream, &mut reader, Duration::from_millis(20)),
            Some(ToProducer::Focus(true))
        ) {
            got_focus = true;
            break;
        }
    }
    assert!(got_focus, "bağlantı sonrası Focus(true) gönderilmedi");

    drop(stream);
    session.send_command_for_test(&format!("bwipeout! {}", buf.0));
    pump_until(&mut session, TIMEOUT, |s| {
        only_surface(s).is_none()
            && !s.has_closing_producers_for_test()
            && !s.has_pending_disconnects_for_test()
    });
}

#[test]
fn v2_canvas_pointer_and_scroll_use_updated_modifiers_after_focus_loss() {
    use nvgui_ipc::canvas::{PointerKind, ToProducer};

    let (mut session, _tmp) = new_test_session("rs7-mods");
    wait_ready_ui(&mut session);
    session.exec_lua_for_test(r#"require("nvgui").canvas({ argv = { "sleep", "30" } })"#);
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_some());
    let sref = only_surface(&session).expect("canvas");
    let buf = only_buf(&session);

    let sock_path = session
        .runtime_dir()
        .join(format!("c{}-{}.sock", sref.id.0, sref.generation));
    let (stream, mut reader) = connect_v2_canvas(&sock_path);

    let deadline = Instant::now() + TIMEOUT;
    let mut connected = false;
    while Instant::now() < deadline {
        session.pump();
        if matches!(
            recv_producer_msg(&stream, &mut reader, Duration::from_millis(20)),
            Some(ToProducer::Viewport(_))
        ) {
            connected = true;
            break;
        }
    }
    assert!(connected, "v2 canvas Connected olayı işlenmedi");

    let layout = PixelLayout {
        width: OUTPUT.width,
        height: OUTPUT.height,
        stride: OUTPUT.width * 4,
        format: PixelFormat::Rgba8,
        alpha: AlphaMode::Premultiplied,
    };
    let frame = CpuFrame {
        key: ImageKey {
            owner: sref,
            part: PartId(0),
        },
        seq: 1,
        layout,
        pixels: Arc::from(vec![0u8; (OUTPUT.width * OUTPUT.height * 4) as usize]),
        damage: Vec::new(),
    };
    session.canvas_event_for_test(CanvasEvent::Frame(frame));
    pump_until(&mut session, TIMEOUT, |s| {
        s.scene()
            .nodes
            .iter()
            .any(|n| matches!(n.draw, Draw::Image { image, .. } if image.owner == sref))
    });

    let img_clip = session
        .scene()
        .nodes
        .iter()
        .find_map(|n| match n.draw {
            Draw::Image { image, .. } if image.owner == sref => Some(n.clip),
            _ => None,
        })
        .expect("canvas image node");
    let center = Point {
        x: img_clip.x + img_clip.width * 0.5,
        y: img_clip.y + img_clip.height * 0.5,
    };

    session.dispatch(SessionEvent::Platform(PlatformEvent::Pointer(
        PointerEvent::Motion { position: center },
    )));
    session.dispatch(SessionEvent::Platform(PlatformEvent::Focus(false)));
    let expected = Modifiers {
        shift: true,
        ctrl: true,
        alt: false,
        logo: false,
    };
    session.dispatch(SessionEvent::Platform(PlatformEvent::Modifiers(expected)));
    session.dispatch(SessionEvent::Platform(PlatformEvent::Pointer(
        PointerEvent::Button {
            button: 0x110,
            pressed: true,
        },
    )));
    session.dispatch(SessionEvent::Platform(PlatformEvent::Pointer(
        PointerEvent::Scroll { dx: 0.0, dy: 15.0 },
    )));
    session.dispatch(SessionEvent::Platform(PlatformEvent::Pointer(
        PointerEvent::Button {
            button: 0x110,
            pressed: false,
        },
    )));

    let deadline = Instant::now() + TIMEOUT;
    let mut saw_press = false;
    let mut saw_scroll = false;
    while Instant::now() < deadline && !(saw_press && saw_scroll) {
        session.pump();
        match recv_producer_msg(&stream, &mut reader, Duration::from_millis(20)) {
            Some(ToProducer::Pointer(p)) if p.kind == PointerKind::Press && p.button == 0x110 => {
                assert_eq!(p.mods, expected);
                saw_press = true;
            }
            Some(ToProducer::Scroll(sc)) => {
                assert_eq!(sc.mods, expected);
                saw_scroll = true;
            }
            _ => {}
        }
    }
    assert!(saw_press, "güncel mods ile Press alınamadı");
    assert!(saw_scroll, "güncel mods ile Scroll alınamadı");

    drop(stream);
    session.send_command_for_test(&format!("bwipeout! {}", buf.0));
    pump_until(&mut session, TIMEOUT, |s| {
        only_surface(s).is_none()
            && !s.has_closing_producers_for_test()
            && !s.has_pending_disconnects_for_test()
    });
}

fn rmpv_map(pairs: Vec<(&str, rmpv::Value)>) -> rmpv::Value {
    rmpv::Value::Map(
        pairs
            .into_iter()
            .map(|(k, v)| (rmpv::Value::from(k), v))
            .collect(),
    )
}

fn read_pipe_timeout(mut read: std::io::PipeReader) -> Vec<u8> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let res = read.read_to_end(&mut out).map(|_| out);
        let _ = tx.send(res);
    });
    rx.recv_timeout(Duration::from_secs(2))
        .expect("pano borusu zaman aşımı")
        .expect("pano borusu okunamadı")
}

fn offer_seq(cmds: &[WaylandCmd]) -> Option<u64> {
    cmds.iter().find_map(|cmd| match cmd {
        WaylandCmd::Data(Data::Offer(seq, _)) => Some(*seq),
        _ => None,
    })
}

fn assert_isolate_before_spawn(cmds: &[WaylandCmd], sref: SurfaceRef, label: &str) {
    let isolate = cmds
        .iter()
        .position(|c| matches!(c, WaylandCmd::Isolate(s) if *s == sref))
        .unwrap_or_else(|| panic!("{label}: Isolate gönderilmedi: {cmds:?}"));
    let spawn = cmds
        .iter()
        .position(|c| matches!(c, WaylandCmd::Spawn(s, _) if *s == sref))
        .unwrap_or_else(|| panic!("{label}: Spawn gönderilmedi: {cmds:?}"));
    assert!(
        isolate < spawn,
        "{label}: Isolate ({isolate}) Spawn ({spawn}) öncesi değil: {cmds:?}"
    );
}

#[test]
fn isolated_precedes_spawn_for_snapshot_spawn_and_restart() {
    let (mut session, _tmp) = new_test_session("bulgu3-isolate");
    wait_ready_ui(&mut session);
    session.take_wayland_cmds_for_test();

    // 1) attach snapshot yolu
    let snapshot = rmpv_map(vec![(
        "surfaces",
        rmpv::Value::Array(vec![rmpv_map(vec![
            ("buf", rmpv::Value::from(101i64)),
            ("kind", rmpv::Value::from("wayland")),
            (
                "argv",
                rmpv::Value::Array(vec![rmpv::Value::from("sleep"), rmpv::Value::from("30")]),
            ),
            ("cwd", rmpv::Value::from("")),
            ("isolated", rmpv::Value::from(true)),
        ])]),
    )]);
    session.apply_attach_snapshot_for_test(&snapshot);
    let s1 = session
        .table()
        .surface_for_buf(BufId(101))
        .expect("snapshot yüzeyi");
    assert_isolate_before_spawn(&session.take_wayland_cmds_for_test(), s1, "snapshot");

    // 2) SpawnWayland yolu
    session.lua_event_for_test(LuaEvent::SpawnWayland {
        buf: BufId(102),
        argv: vec!["sleep".into(), "30".into()],
        cwd: String::new(),
        env: Environment::default(),
        isolated: true,
    });
    let s2 = session
        .table()
        .surface_for_buf(BufId(102))
        .expect("spawn yüzeyi");
    assert_isolate_before_spawn(&session.take_wayland_cmds_for_test(), s2, "spawn_wayland");

    // 3) Restart yolu
    session.lua_event_for_test(LuaEvent::Restart {
        buf: BufId(102),
        argv: vec!["sleep".into(), "30".into()],
        cwd: String::new(),
        env: Environment::default(),
        isolated: true,
    });
    let s2_new = session
        .table()
        .surface_for_buf(BufId(102))
        .expect("restart yüzeyi");
    assert_ne!(s2_new, s2);
    assert_isolate_before_spawn(&session.take_wayland_cmds_for_test(), s2_new, "restart");

    // 4) Yalıtımsız yüzeyde Isolate gönderilmez.
    session.lua_event_for_test(LuaEvent::SpawnWayland {
        buf: BufId(103),
        argv: vec!["sleep".into(), "30".into()],
        cwd: String::new(),
        env: Environment::default(),
        isolated: false,
    });
    let s3 = session
        .table()
        .surface_for_buf(BufId(103))
        .expect("normal yüzey");
    let cmds = session.take_wayland_cmds_for_test();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, WaylandCmd::Spawn(s, _) if *s == s3))
    );
    assert!(
        !cmds
            .iter()
            .any(|c| matches!(c, WaylandCmd::Isolate(s) if *s == s3))
    );
}

#[test]
fn private_paste_survives_rereads_and_restores_selection() {
    let (mut session, _tmp) = new_test_session("bulgu4-single");
    wait_ready_ui(&mut session);
    session.lua_event_for_test(LuaEvent::SpawnWayland {
        buf: BufId(201),
        argv: vec!["sleep".into(), "30".into()],
        cwd: String::new(),
        env: Environment::default(),
        isolated: false,
    });
    let sref_a = session
        .table()
        .surface_for_buf(BufId(201))
        .expect("yüzey A");
    session.take_wayland_cmds_for_test();

    // Önce yerel bir seçim konulsun; paste sonrası geri yüklenmeli.
    session.transfer_command_for_test(rmpv_map(vec![
        ("op", rmpv::Value::from("copy")),
        ("text", rmpv::Value::Binary(b"eski-pano".to_vec())),
    ]));
    let prev_seq = offer_seq(&session.take_wayland_cmds_for_test()).expect("önceki teklif");

    let expected = "ağaç ŞİĞÜÖÇ ıi\nikinci \"satır\" `x`\n";
    session.transfer_command_for_test(rmpv_map(vec![
        ("op", rmpv::Value::from("paste")),
        ("buf", rmpv::Value::from(201i64)),
        ("text", rmpv::Value::Binary(expected.as_bytes().to_vec())),
    ]));
    let cmds = session.take_wayland_cmds_for_test();
    let paste_seq = offer_seq(&cmds).expect("paste teklifi");
    assert_ne!(paste_seq, prev_seq);
    assert!(session.next_deadline().is_some());
    let offer_pos = cmds
        .iter()
        .position(|c| matches!(c, WaylandCmd::Data(Data::Offer(s, _)) if *s == paste_seq))
        .expect("teklif konumu");
    let focus_pos = cmds
        .iter()
        .position(|c| matches!(c, WaylandCmd::KeyboardFocus(Some(k)) if k.owner == sref_a))
        .expect("odak konumu");
    let paste_pos = cmds
        .iter()
        .position(|c| matches!(c, WaylandCmd::Paste(s, _) if *s == sref_a))
        .expect("paste konumu");
    assert!(focus_pos < offer_pos && offer_pos < paste_pos);

    // KWrite panoya önce bakar, yapıştırırken yeniden okur.
    for _ in 0..2 {
        let (r1, w1) = std::io::pipe().expect("boru 1");
        session.embedded_data_for_test(Data::Read(
            paste_seq,
            "text/plain;charset=utf-8".into(),
            OwnedFd::from(w1).into(),
        ));
        assert_eq!(read_pipe_timeout(r1), expected.as_bytes());
    }
    session.expire_private_for_test();
    session.pump();
    let after = session.take_wayland_cmds_for_test();
    assert!(
        after
            .iter()
            .any(|c| matches!(c, WaylandCmd::Data(Data::Offer(s, _)) if *s == prev_seq)),
        "önceki seçim geri yüklenmedi: {after:?}"
    );

    // Süresi dolan teklif boş kapanır.
    let (r2, w2) = std::io::pipe().expect("boru 2");
    session.embedded_data_for_test(Data::Read(
        paste_seq,
        "text/plain;charset=utf-8".into(),
        OwnedFd::from(w2).into(),
    ));
    assert!(read_pipe_timeout(r2).is_empty());
}

#[test]
fn private_paste_cleared_before_focus_change_and_on_expiry() {
    let (mut session, _tmp) = new_test_session("bulgu4-focus-ttl");
    wait_ready_ui(&mut session);
    for buf in [211i64, 212i64] {
        session.lua_event_for_test(LuaEvent::SpawnWayland {
            buf: BufId(buf),
            argv: vec!["sleep".into(), "30".into()],
            cwd: String::new(),
            env: Environment::default(),
            isolated: false,
        });
    }
    let sref_b = session
        .table()
        .surface_for_buf(BufId(212))
        .expect("yüzey B");
    session.take_wayland_cmds_for_test();

    session.transfer_command_for_test(rmpv_map(vec![
        ("op", rmpv::Value::from("copy")),
        ("text", rmpv::Value::Binary(b"kalici".to_vec())),
    ]));
    let prev_seq = offer_seq(&session.take_wayland_cmds_for_test()).expect("önceki teklif");

    let paste_to_a = |session: &mut Session| {
        session.transfer_command_for_test(rmpv_map(vec![
            ("op", rmpv::Value::from("paste")),
            ("buf", rmpv::Value::from(211i64)),
            ("text", rmpv::Value::Binary(b"gizli-yazmac".to_vec())),
        ]));
        offer_seq(&session.take_wayland_cmds_for_test()).expect("paste teklifi")
    };

    // 1) Odak A -> B kayınca geri yükleme KeyboardFocus(B) öncesinde gider.
    let paste_seq = paste_to_a(&mut session);
    session.lua_event_for_test(LuaEvent::Focus { buf: BufId(212) });
    let cmds = session.take_wayland_cmds_for_test();
    let restore = cmds
        .iter()
        .position(|c| matches!(c, WaylandCmd::Data(Data::Offer(s, _)) if *s == prev_seq))
        .unwrap_or_else(|| panic!("geri yükleme yok: {cmds:?}"));
    let focus_b = cmds
        .iter()
        .position(|c| matches!(c, WaylandCmd::KeyboardFocus(Some(k)) if k.owner == sref_b))
        .unwrap_or_else(|| panic!("KeyboardFocus(B) yok: {cmds:?}"));
    assert!(
        restore < focus_b,
        "geri yükleme KeyboardFocus(B) öncesi değil: {cmds:?}"
    );
    let (r, w) = std::io::pipe().expect("boru");
    session.embedded_data_for_test(Data::Read(
        paste_seq,
        "text/plain;charset=utf-8".into(),
        OwnedFd::from(w).into(),
    ));
    assert!(read_pipe_timeout(r).is_empty());

    // 2) Odak A -> None kayınca temizleme KeyboardFocus(None) öncesinde gider.
    let paste_seq = paste_to_a(&mut session);
    session.clear_keyboard_focus_for_test();
    let cmds = session.take_wayland_cmds_for_test();
    let restore = cmds
        .iter()
        .position(|c| matches!(c, WaylandCmd::Data(Data::Offer(s, _)) if *s == prev_seq))
        .unwrap_or_else(|| panic!("geri yükleme yok: {cmds:?}"));
    let focus_none = cmds
        .iter()
        .position(|c| matches!(c, WaylandCmd::KeyboardFocus(None)))
        .unwrap_or_else(|| panic!("KeyboardFocus(None) yok: {cmds:?}"));
    assert!(
        restore < focus_none,
        "geri yükleme KeyboardFocus(None) öncesi değil: {cmds:?}"
    );
    let (r, w) = std::io::pipe().expect("boru");
    session.embedded_data_for_test(Data::Read(
        paste_seq,
        "text/plain;charset=utf-8".into(),
        OwnedFd::from(w).into(),
    ));
    assert!(read_pipe_timeout(r).is_empty());

    // 3) TTL dolunca poll_data seçimi geri yükler ve paste teklifini kapatır.
    let paste_seq = paste_to_a(&mut session);
    assert!(session.next_deadline().is_some());
    session.expire_private_for_test();
    session.pump();
    let cmds = session.take_wayland_cmds_for_test();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, WaylandCmd::Data(Data::Offer(s, _)) if *s == prev_seq)),
        "süre dolunca önceki seçim geri yüklenmedi: {cmds:?}"
    );
    let (r, w) = std::io::pipe().expect("boru");
    session.embedded_data_for_test(Data::Read(
        paste_seq,
        "text/plain;charset=utf-8".into(),
        OwnedFd::from(w).into(),
    ));
    assert!(read_pipe_timeout(r).is_empty());

    // 4) Önceki kaynak Client ise paste iptal ettiği için compositor seçimi boşaltılır.
    session.embedded_data_for_test(Data::Offer(99, vec!["text/plain;charset=utf-8".into()]));
    let paste_seq = paste_to_a(&mut session);
    session.expire_private_for_test();
    session.pump();
    let cmds = session.take_wayland_cmds_for_test();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, WaylandCmd::Data(Data::Offer(0, m)) if m.is_empty())),
        "istemci kaynağı sonrası boş teklif gönderilmedi: {cmds:?}"
    );
    let (r, w) = std::io::pipe().expect("boru");
    session.embedded_data_for_test(Data::Read(
        paste_seq,
        "text/plain;charset=utf-8".into(),
        OwnedFd::from(w).into(),
    ));
    assert!(read_pipe_timeout(r).is_empty());
}

#[test]
fn embed_canvas_tracks_visibility_size_font_zoom_and_wipe() {
    use nvgui_ipc::canvas::ToProducer;

    let (mut session, _tmp) = new_test_session("embed-canvas");
    wait_ready_ui(&mut session);
    session.exec_lua_for_test(r#"require("nvgui").canvas({ argv = { "sleep", "30" } })"#);
    pump_until(&mut session, TIMEOUT, |s| only_surface(s).is_some());
    let sref = only_surface(&session).expect("canvas");
    let source_buf = only_buf(&session);

    let sock_path = session
        .runtime_dir()
        .join(format!("c{}-{}.sock", sref.id.0, sref.generation));
    let (stream, mut reader) = connect_v2_canvas(&sock_path);

    let mut last_visible = None;
    let mut last_size = None;
    type WaitPred<'a> = dyn Fn(&Session, Option<bool>, Option<Size>) -> bool + 'a;
    fn wait_until(
        session: &mut Session,
        stream: &std::os::unix::net::UnixStream,
        reader: &mut nvgui_ipc::wire::FrameReader,
        last_visible: &mut Option<bool>,
        last_size: &mut Option<Size>,
        pred: &WaitPred<'_>,
        label: &str,
    ) {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            session.pump();
            while let Some(msg) = recv_producer_msg(stream, reader, Duration::from_millis(10)) {
                match msg {
                    ToProducer::Visible(v) => *last_visible = Some(v),
                    ToProducer::Resized { size, .. } => *last_size = Some(size),
                    _ => {}
                }
            }
            if pred(session, *last_visible, *last_size) {
                return;
            }
        }
        panic!(
            "{label} zaman aşımına uğradı (last_visible={last_visible:?}, last_size={last_size:?})\n{}",
            grid_dump(session),
        );
    }

    // Bağlantı kurulduktan sonra üreticinin başlangıç durumunu almasını bekle.
    let deadline = Instant::now() + TIMEOUT;
    let mut got_viewport = false;
    while Instant::now() < deadline && !got_viewport {
        session.pump();
        while let Some(msg) = recv_producer_msg(&stream, &mut reader, Duration::from_millis(10)) {
            match msg {
                ToProducer::Viewport(_) => got_viewport = true,
                ToProducer::Visible(v) => last_visible = Some(v),
                ToProducer::Resized { size, .. } => last_size = Some(size),
                _ => {}
            }
        }
    }
    assert!(got_viewport, "ilk Viewport gelmedi");

    // Kaynak buffer'ı yeni sekmeye geçerek gizle; uygulama buffer'ı yeni sekmede açılsın.
    session.exec_lua_for_test(
        r#"
        vim.cmd("tabnew")
        local app = vim.api.nvim_create_buf(false, true)
        vim.g.nvgui_test_app = app
        vim.api.nvim_win_set_buf(0, app)
        "#,
    );
    wait_until(
        &mut session,
        &stream,
        &mut reader,
        &mut last_visible,
        &mut last_size,
        &|s, vis, _| {
            vis == Some(false)
                && !s
                    .scene()
                    .nodes
                    .iter()
                    .any(|n| matches!(n.draw, Draw::Image { image, .. } if image.owner == sref))
        },
        "kaynak gizlenince Visible(false)",
    );

    let cell = session.cell_size();
    let expected = Size {
        width: cell.width * 6,
        height: cell.height * 4,
    };

    // Önce embed kaydı gönder, ardından 4x6 yer tutucu işaretlerini uygulama buffer'ına yaz.
    session.exec_lua_for_test(&format!(
        r#"
        local app = vim.g.nvgui_test_app
        require("nvgui.sync").notify("embed", {{
            app = app, id = 1, source = {}, rows = 4, cols = 6,
        }})
        local lines = {{}}
        for r = 0, 3 do
            local row = {{}}
            for c = 0, 5 do
                row[#row + 1] = vim.fn.nr2char(0x10EEEE)
                    .. vim.fn.nr2char(0x0300 + 1)
                    .. vim.fn.nr2char(0x0300 + r)
                    .. vim.fn.nr2char(0x0300 + math.floor(c / 112))
                    .. vim.fn.nr2char(0x0300 + (c % 112))
            end
            lines[#lines + 1] = table.concat(row)
        end
        vim.api.nvim_buf_set_lines(app, 0, -1, false, lines)
        "#,
        source_buf.0
    ));

    wait_until(
        &mut session,
        &stream,
        &mut reader,
        &mut last_visible,
        &mut last_size,
        &|_, vis, sz| vis == Some(true) && sz == Some(expected),
        "embed işaretleri sonrası Resized ve Visible(true)",
    );

    // Üretici kare yollayınca sahnede Draw::Embed olmalı ve imleç korunmalı.
    let layout = PixelLayout {
        width: expected.width,
        height: expected.height,
        stride: expected.width * 4,
        format: PixelFormat::Rgba8,
        alpha: AlphaMode::Premultiplied,
    };
    let frame = CpuFrame {
        key: ImageKey {
            owner: sref,
            part: PartId(0),
        },
        seq: 1,
        layout,
        pixels: Arc::from(vec![0u8; (expected.width * expected.height * 4) as usize]),
        damage: Vec::new(),
    };
    session.canvas_event_for_test(CanvasEvent::Frame(frame));
    pump_until(&mut session, TIMEOUT, |s| {
        s.scene()
            .nodes
            .iter()
            .any(|n| matches!(n.draw, Draw::Embed { image, .. } if image.owner == sref))
    });
    assert!(
        !session
            .scene()
            .nodes
            .iter()
            .any(|n| matches!(n.draw, Draw::Image { image, .. } if image.owner == sref))
    );
    assert!(
        session
            .scene()
            .nodes
            .iter()
            .any(|n| matches!(n.draw, Draw::Cursor { .. }))
    );

    // Yazı boyutu değişince yeni hücre boyutuna göre Resized yeniden gönderilmeli.
    session.lua_event_for_test(LuaEvent::FontZoom(4.0));
    let zoomed_cell = session.cell_size();
    let zoomed_size = Size {
        width: zoomed_cell.width * 6,
        height: zoomed_cell.height * 4,
    };
    assert_ne!(zoomed_size, expected);
    wait_until(
        &mut session,
        &stream,
        &mut reader,
        &mut last_visible,
        &mut last_size,
        &|_, _, sz| sz == Some(zoomed_size),
        "font_zoom sonrası Resized",
    );

    // İşaretler silinince Visible(false) gider ve Draw::Embed sahneden kalkar.
    session.exec_lua_for_test(
        r#"vim.api.nvim_buf_set_lines(vim.g.nvgui_test_app, 0, -1, false, { "temiz" })"#,
    );
    wait_until(
        &mut session,
        &stream,
        &mut reader,
        &mut last_visible,
        &mut last_size,
        &|s, vis, _| {
            vis == Some(false)
                && !s
                    .scene()
                    .nodes
                    .iter()
                    .any(|n| matches!(n.draw, Draw::Embed { .. }))
        },
        "işaret silinince Visible(false)",
    );

    drop(stream);
    session.exec_lua_for_test(r#"vim.cmd("bwipeout! " .. vim.g.nvgui_test_app)"#);
    session.send_command_for_test(&format!("bwipeout! {}", source_buf.0));
    pump_until(&mut session, TIMEOUT, |s| {
        only_surface(s).is_none()
            && !s.has_closing_producers_for_test()
            && !s.has_pending_disconnects_for_test()
    });
}
