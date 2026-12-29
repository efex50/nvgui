use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use nvgui_core::geometry::{Point, Size};
use nvgui_core::input::{InputMode, KeyEvent, Modifiers, PlatformEvent, PointerEvent};
use nvgui_core::scene::Draw;
use nvgui_core::surface::SurfaceState;
use nvgui_core::ui::{Cell, InputConfig, LuaEvent, UiOp};
use nvgui_nvim::{Endpoint, NvimEvent};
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

fn new_test_session(prefix: &str) -> (Session, TempDirGuard) {
    let tmp = TempDirGuard::new(prefix);
    let runtime = tmp.path().join("run");
    let mut cfg = SessionConfig::new(
        Endpoint::Embed {
            program: "nvim".to_owned(),
            // -n: paralel nvim'ler aynı takas adını kapışınca E303 + "Press ENTER" çıkıyor.
            args: ["--embed", "--clean", "-n"].map(str::to_owned).to_vec(),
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
