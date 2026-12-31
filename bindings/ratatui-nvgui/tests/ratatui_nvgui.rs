use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::widgets::{Clear, Paragraph, Widget};
use ratatui_core::buffer::{Buffer, CellWidth};
use ratatui_nvgui::{MAX_COLS, MAX_ID, MAX_ROWS, Nvgui};
use rmpv::Value;
use std::io::{BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const TEST_TIMEOUT: Duration = Duration::from_secs(5);
const CHILD_ENV: &str = "RATATUI_NVGUI_TEST_CHILD";

fn run_in_child(test_name: &str, nvim: Option<&Path>) -> bool {
    if std::env::var_os(CHILD_ENV).is_some() {
        return true;
    }
    let exe = std::env::current_exe().expect("test ikilisi bulunamadı");
    let mut cmd = Command::new(exe);
    cmd.env(CHILD_ENV, "1")
        .arg("--exact")
        .arg(test_name)
        .arg("--nocapture");
    match nvim {
        Some(path) => {
            cmd.env("NVIM", path);
        }
        None => {
            cmd.env_remove("NVIM");
        }
    }
    let status = cmd.status().expect("alt test süreci çalıştırılamadı");
    assert!(
        status.success(),
        "{test_name} alt süreci başarısız: {status}"
    );
    false
}

fn temp_socket_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ratatui-nvgui-{}-{label}.sock", std::process::id()))
}

fn child_socket_path() -> PathBuf {
    PathBuf::from(std::env::var_os("NVIM").expect("NVIM tanımlı olmalı"))
}

#[derive(Debug)]
enum ServerMsg {
    Hello {
        args: Vec<(Value, Value)>,
    },
    Call {
        func: String,
        args: Vec<(Value, Value)>,
    },
    Reply {
        msgid: u64,
        error: Value,
    },
}

struct FakeServer {
    path: PathBuf,
    rx: Receiver<ServerMsg>,
    ctrl_tx: Sender<ServerCmd>,
    handle: Option<JoinHandle<()>>,
}

enum ServerCmd {
    Notify(Vec<(Value, Value)>, bool),
    Request(u64),
    Kill,
}

impl FakeServer {
    fn start_at(path: PathBuf, initial_attached: bool, byte_by_byte: bool) -> Self {
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).expect("sahte soket açılamadı");
        let (tx, rx) = mpsc::channel();
        let (ctrl_tx, ctrl_rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let Ok(mut writer) = stream.try_clone() else {
                return;
            };
            let ctrl_tx_reader = tx.clone();
            let Ok(mut ctrl_writer) = stream.try_clone() else {
                return;
            };
            let ctrl_thread = std::thread::spawn(move || {
                while let Ok(cmd) = ctrl_rx.recv() {
                    match cmd {
                        ServerCmd::Notify(map, slow) => {
                            let frame = Value::Array(vec![
                                Value::from(2u64),
                                Value::from("nvgui_embed"),
                                Value::Array(vec![Value::Map(map)]),
                            ]);
                            if write_msgpack(&mut ctrl_writer, &frame, slow).is_err() {
                                break;
                            }
                        }
                        ServerCmd::Request(msgid) => {
                            let frame = Value::Array(vec![
                                Value::from(0u64),
                                Value::from(msgid),
                                Value::from("ping"),
                                Value::Array(vec![]),
                            ]);
                            if write_msgpack(&mut ctrl_writer, &frame, false).is_err() {
                                break;
                            }
                        }
                        ServerCmd::Kill => {
                            let _ = ctrl_writer.shutdown(Shutdown::Both);
                            break;
                        }
                    }
                }
            });

            let mut reader = BufReader::new(stream);
            while let Ok(val) = rmpv::decode::read_value(&mut reader) {
                let Some(items) = val.as_array() else {
                    continue;
                };
                match items.first().and_then(Value::as_u64) {
                    Some(0) if items.len() == 4 => {
                        let msgid = items[1].as_u64().unwrap_or(0);
                        let method = items[2].as_str().unwrap_or("");
                        if method == "nvim_get_api_info" {
                            let reply = Value::Array(vec![
                                Value::from(1u64),
                                Value::from(msgid),
                                Value::Nil,
                                Value::Array(vec![Value::from(7u64), Value::Map(vec![])]),
                            ]);
                            if write_msgpack(&mut writer, &reply, byte_by_byte).is_err() {
                                break;
                            }
                        } else if method == "nvim_exec_lua" {
                            let args = extract_lua_args(&items[3]);
                            let _ = ctrl_tx_reader.send(ServerMsg::Hello { args });
                            let reply = Value::Array(vec![
                                Value::from(1u64),
                                Value::from(msgid),
                                Value::Nil,
                                Value::Map(vec![
                                    (Value::from("ok"), Value::from(true)),
                                    (Value::from("attached"), Value::from(initial_attached)),
                                ]),
                            ]);
                            if write_msgpack(&mut writer, &reply, byte_by_byte).is_err() {
                                break;
                            }
                        }
                    }
                    Some(2) if items.len() == 3 && items[1].as_str() == Some("nvim_exec_lua") => {
                        let code = items[2]
                            .as_array()
                            .and_then(|a| a.first())
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let func = code
                            .strip_prefix("require(\"nvgui.embed\").")
                            .and_then(|s| s.strip_suffix("(...)"))
                            .unwrap_or("")
                            .to_owned();
                        let args = extract_lua_args(&items[2]);
                        if ctrl_tx_reader.send(ServerMsg::Call { func, args }).is_err() {
                            break;
                        }
                    }
                    Some(1) if items.len() == 4 => {
                        let msgid = items[1].as_u64().unwrap_or(0);
                        let _ = ctrl_tx_reader.send(ServerMsg::Reply {
                            msgid,
                            error: items[2].clone(),
                        });
                    }
                    _ => {}
                }
            }
            let _ = ctrl_thread.join();
        });
        Self {
            path,
            rx,
            ctrl_tx,
            handle: Some(handle),
        }
    }

    fn recv(&self) -> ServerMsg {
        self.rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("sunucu beklenen mesajı zamanında almadı")
    }

    fn assert_no_msg(&self, wait: Duration) {
        assert!(
            self.rx.recv_timeout(wait).is_err(),
            "beklenmeyen ekstra mesaj geldi"
        );
    }

    fn notify(&self, map: Vec<(Value, Value)>, byte_by_byte: bool) {
        let _ = self.ctrl_tx.send(ServerCmd::Notify(map, byte_by_byte));
    }

    fn send_request(&self, msgid: u64) {
        let _ = self.ctrl_tx.send(ServerCmd::Request(msgid));
    }

    fn kill(mut self) {
        let _ = self.ctrl_tx.send(ServerCmd::Kill);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        let _ = self.ctrl_tx.send(ServerCmd::Kill);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn write_msgpack(
    writer: &mut UnixStream,
    value: &Value,
    byte_by_byte: bool,
) -> std::io::Result<()> {
    let mut buf = Vec::new();
    rmpv::encode::write_value(&mut buf, value).map_err(|e| std::io::Error::other(e.to_string()))?;
    if byte_by_byte {
        for chunk in buf.chunks(1) {
            writer.write_all(chunk)?;
            writer.flush()?;
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    } else {
        writer.write_all(&buf)?;
        writer.flush()
    }
}

fn extract_lua_args(params: &Value) -> Vec<(Value, Value)> {
    params
        .as_array()
        .and_then(|a| a.get(1))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_map)
        .cloned()
        .unwrap_or_default()
}

fn arg<'a>(args: &'a [(Value, Value)], key: &str) -> Option<&'a Value> {
    args.iter()
        .find(|(k, _)| k.as_str() == Some(key))
        .map(|(_, v)| v)
}

fn wait_until(mut pred: impl FnMut() -> bool, msg: &str) {
    let deadline = Instant::now() + TEST_TIMEOUT;
    while Instant::now() < deadline {
        if pred() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{msg}");
}

fn expected_mark(id: u8, row: u16, col: u16) -> Vec<u32> {
    vec![
        0x10EEEE,
        0x0300 + u32::from(id),
        0x0300 + u32::from(row),
        0x0300 + u32::from(col / 112),
        0x0300 + u32::from(col % 112),
    ]
}

fn cell_codepoints(buf: &Buffer, x: u16, y: u16) -> Vec<u32> {
    buf.cell((x, y))
        .expect("hücre yok")
        .symbol()
        .chars()
        .map(|c| c as u32)
        .collect()
}

#[test]
fn missing_nvim_env_renders_centered_clipped_alt() {
    if !run_in_child("missing_nvim_env_renders_centered_clipped_alt", None) {
        return;
    }
    let gui = Nvgui::connect();
    assert!(!gui.is_attached());
    assert!(!gui.changed());

    let surface = gui.image("kapak.jpg");
    let mut buf = Buffer::empty(Rect::new(0, 0, 10, 3));
    surface
        .widget()
        .alt("merhaba")
        .background(Color::Rgb(10, 20, 30))
        .render(Rect::new(0, 0, 10, 3), &mut buf);
    let row: String = (0..10)
        .map(|x| buf.cell((x, 1)).unwrap().symbol())
        .collect();
    assert_eq!(row, " merhaba  ");
    assert_eq!(buf.cell((0, 0)).unwrap().bg, Color::Rgb(10, 20, 30));

    let mut small = Buffer::empty(Rect::new(0, 0, 4, 1));
    (&surface.widget().alt("uzun-metin")).render(Rect::new(0, 0, 4, 1), &mut small);
    let clipped: String = (0..4)
        .map(|x| small.cell((x, 0)).unwrap().symbol())
        .collect();
    assert_eq!(clipped, "uzun");

    // Türkçe karakterler ve & referansla çizim.
    let mut tr = Buffer::empty(Rect::new(0, 0, 3, 1));
    surface
        .widget()
        .alt("çöğü")
        .render(Rect::new(0, 0, 3, 1), &mut tr);
    let tr_text: String = (0..3).map(|x| tr.cell((x, 0)).unwrap().symbol()).collect();
    assert_eq!(tr_text, "çöğ");
    (&surface).render(Rect::new(0, 0, 4, 1), &mut small);
}

#[test]
fn exact_mark_codepoints_clipping_and_overlay() {
    let sock = temp_socket_path("marks");
    if !run_in_child("exact_mark_codepoints_clipping_and_overlay", Some(&sock)) {
        return;
    }
    let server = FakeServer::start_at(child_socket_path(), true, false);
    let gui = Nvgui::connect();
    let _hello = server.recv();
    wait_until(|| gui.is_attached(), "bağlanamadı");

    let surface = gui.image("kapak.jpg");
    // Üst/sol taşan ve 2000 sütunu aşan alan: panik yok, asıl (row, col) yazılır.
    let mut buf = Buffer::empty(Rect::new(2, 3, 120, 10));
    let widget_area = Rect::new(0, 1, 2050, 150);
    surface
        .widget()
        .alt("kapak")
        .background(Color::Rgb(1, 2, 3))
        .render(widget_area, &mut buf);

    assert_eq!(cell_codepoints(&buf, 2, 3), expected_mark(1, 2, 2));
    assert_eq!(cell_codepoints(&buf, 111, 3), expected_mark(1, 2, 111));
    assert_eq!(cell_codepoints(&buf, 112, 3), expected_mark(1, 2, 112));
    assert_eq!(buf.cell((2, 3)).unwrap().bg, Color::Rgb(1, 2, 3));
    assert_eq!(buf.cell((2, 3)).unwrap().symbol().cell_width(), 1);

    // Clear + Paragraph üstte yazıldığında işaretleri örter.
    let overlay = Rect::new(2, 3, 5, 1);
    Clear.render(overlay, &mut buf);
    Paragraph::new("YARDM").render(overlay, &mut buf);
    let text: String = (2..7).map(|x| buf.cell((x, 3)).unwrap().symbol()).collect();
    assert_eq!(text, "YARDM");
    assert_eq!(cell_codepoints(&buf, 7, 3), expected_mark(1, 2, 7));

    match server.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "set");
            assert_eq!(
                arg(&args, "rows").and_then(Value::as_u64),
                Some(u64::from(MAX_ROWS))
            );
            assert_eq!(
                arg(&args, "cols").and_then(Value::as_u64),
                Some(u64::from(MAX_COLS))
            );
            assert_eq!(
                arg(&args, "background").and_then(Value::as_str),
                Some("#010203")
            );
        }
        other => panic!("set bekleniyordu: {other:?}"),
    }

    // Sağ/alt sınır testi: row=111, col=1999 (17*112 + 95); 112/2000 dışı boş kalır.
    let mut edge_buf = Buffer::empty(Rect::new(1998, 110, 5, 4));
    surface
        .widget()
        .render(Rect::new(0, 0, 2050, 150), &mut edge_buf);
    assert_eq!(
        cell_codepoints(&edge_buf, 1999, 111),
        expected_mark(1, 111, 1999)
    );
    assert_eq!(edge_buf.cell((2000, 111)).unwrap().symbol(), " ");
    assert_eq!(edge_buf.cell((1999, 112)).unwrap().symbol(), " ");

    // Tamamen buffer dışındaki alan panik yapmaz.
    surface
        .widget()
        .render(Rect::new(500, 500, 10, 10), &mut buf);
}

#[test]
fn set_only_on_size_change_remove_bye_and_video_events() {
    let sock = temp_socket_path("protocol");
    if !run_in_child(
        "set_only_on_size_change_remove_bye_and_video_events",
        Some(&sock),
    ) {
        return;
    }
    let server = FakeServer::start_at(child_socket_path(), true, false);
    let gui = Nvgui::connect();

    match server.recv() {
        ServerMsg::Hello { args } => {
            assert_eq!(arg(&args, "chan").and_then(Value::as_u64), Some(7));
            assert_eq!(
                arg(&args, "pid").and_then(Value::as_u64),
                Some(u64::from(std::process::id()))
            );
            assert_eq!(arg(&args, "v").and_then(Value::as_u64), Some(1));
        }
        other => panic!("hello bekleniyordu: {other:?}"),
    }
    wait_until(|| gui.is_attached(), "attached bekleniyordu");
    assert!(gui.changed());
    assert!(!gui.changed());

    let mut img = gui.image("kapak.jpg");
    let mut buf = Buffer::empty(Rect::new(0, 0, 20, 10));
    img.widget()
        .alt("kapak")
        .render(Rect::new(0, 0, 10, 5), &mut buf);
    match server.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "set");
            assert_eq!(arg(&args, "id").and_then(Value::as_u64), Some(1));
            assert_eq!(arg(&args, "kind").and_then(Value::as_str), Some("image"));
            let path = arg(&args, "path").and_then(Value::as_str).unwrap();
            assert!(path.starts_with('/') && path.ends_with("kapak.jpg"));
            assert_eq!(arg(&args, "rows").and_then(Value::as_u64), Some(5));
            assert_eq!(arg(&args, "cols").and_then(Value::as_u64), Some(10));
        }
        other => panic!("set bekleniyordu: {other:?}"),
    }

    // Aynı boyut -> hiçbir bildirim gitmemeli.
    img.widget()
        .alt("kapak")
        .render(Rect::new(0, 0, 10, 5), &mut buf);
    server.assert_no_msg(Duration::from_millis(80));

    // Boyut değişince -> yeni set gitmeli.
    img.widget()
        .alt("kapak")
        .render(Rect::new(0, 0, 12, 6), &mut buf);
    match server.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "set");
            assert_eq!(arg(&args, "rows").and_then(Value::as_u64), Some(6));
            assert_eq!(arg(&args, "cols").and_then(Value::as_u64), Some(12));
        }
        other => panic!("set bekleniyordu: {other:?}"),
    }

    // set_path -> yeni set gitmeli.
    img.set_path("baska.jpg");
    match server.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "set");
            let path = arg(&args, "path").and_then(Value::as_str).unwrap();
            assert!(path.ends_with("baska.jpg"));
        }
        other => panic!("set_path için set bekleniyordu: {other:?}"),
    }

    // Video denetimi ve durum olayı.
    let film = gui.video("film.mkv");
    film.widget()
        .alt("film")
        .render(Rect::new(0, 0, 8, 4), &mut buf);
    let _ = server.recv();
    film.pause();
    match server.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "video");
            assert_eq!(arg(&args, "id").and_then(Value::as_u64), Some(2));
            assert_eq!(arg(&args, "pause").and_then(Value::as_bool), Some(true));
        }
        other => panic!("video pause bekleniyordu: {other:?}"),
    }
    film.seek(12.5);
    match server.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "video");
            assert_eq!(arg(&args, "seek").and_then(Value::as_f64), Some(12.5));
            assert_eq!(arg(&args, "relative").and_then(Value::as_bool), Some(false));
        }
        other => panic!("video seek bekleniyordu: {other:?}"),
    }
    film.seek_by(-3.0);
    match server.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "video");
            assert_eq!(arg(&args, "seek").and_then(Value::as_f64), Some(-3.0));
            assert_eq!(arg(&args, "relative").and_then(Value::as_bool), Some(true));
        }
        other => panic!("video seek_by bekleniyordu: {other:?}"),
    }
    film.set_volume(150);
    match server.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "video");
            assert_eq!(arg(&args, "volume").and_then(Value::as_u64), Some(100));
        }
        other => panic!("video volume bekleniyordu: {other:?}"),
    }
    server.notify(
        vec![
            (Value::from("event"), Value::from("video")),
            (Value::from("id"), Value::from(2u64)),
            (Value::from("time"), Value::from(12.5)),
            (Value::from("duration"), Value::from(60u64)),
            (Value::from("paused"), Value::from(true)),
            (Value::from("ended"), Value::from(false)),
        ],
        false,
    );
    wait_until(|| film.status().is_some(), "video durumu gelmedi");
    assert!(gui.changed());
    let st = film.status().unwrap();
    assert_eq!(st.time, 12.5);
    assert_eq!(st.duration, 60.0);
    assert!(st.paused);
    assert!(!st.ended);

    // Sunucu hata olayı -> error() dolu ve alt çizilir.
    server.notify(
        vec![
            (Value::from("event"), Value::from("error")),
            (Value::from("id"), Value::from(1u64)),
            (Value::from("message"), Value::from("bozuk dosya")),
        ],
        false,
    );
    wait_until(
        || img.error().as_deref() == Some("bozuk dosya"),
        "hata gelmedi",
    );
    assert!(gui.changed());
    let mut err_buf = Buffer::empty(Rect::new(0, 0, 12, 6));
    img.widget()
        .alt("kapak")
        .render(Rect::new(0, 0, 12, 6), &mut err_buf);
    let err_row: String = (0..12)
        .map(|x| err_buf.cell((x, 3)).unwrap().symbol())
        .collect();
    assert_eq!(err_row, "   kapak    ");
    server.assert_no_msg(Duration::from_millis(50));

    // Bilinmeyen event yok sayılır; sunucu isteğine hata yanıtı döner.
    server.notify(
        vec![(Value::from("event"), Value::from("bilinmeyen"))],
        false,
    );
    server.send_request(99);
    match server.recv() {
        ServerMsg::Reply { msgid, error } => {
            assert_eq!(msgid, 99);
            assert!(!error.is_nil());
        }
        other => panic!("hata yanıtı bekleniyordu: {other:?}"),
    }

    // attached=false -> alt çizilir; attached=true -> bütün canlı yüzeyler yeniden set edilir.
    server.notify(
        vec![
            (Value::from("event"), Value::from("attached")),
            (Value::from("attached"), Value::from(false)),
        ],
        false,
    );
    wait_until(|| !gui.is_attached(), "ayrılma işlenmedi");
    let mut detached_buf = Buffer::empty(Rect::new(0, 0, 8, 3));
    film.widget()
        .alt("film")
        .render(Rect::new(0, 0, 8, 3), &mut detached_buf);
    let det_row: String = (0..8)
        .map(|x| detached_buf.cell((x, 1)).unwrap().symbol())
        .collect();
    assert_eq!(det_row, "  film  ");

    server.notify(
        vec![
            (Value::from("event"), Value::from("attached")),
            (Value::from("attached"), Value::from(true)),
        ],
        false,
    );
    let mut re_sent = Vec::new();
    for _ in 0..2 {
        match server.recv() {
            ServerMsg::Call { func, args } if func == "set" => {
                re_sent.push((
                    arg(&args, "id").and_then(Value::as_u64).unwrap(),
                    arg(&args, "rows").and_then(Value::as_u64).unwrap(),
                    arg(&args, "cols").and_then(Value::as_u64).unwrap(),
                ));
            }
            other => panic!("tekrar set bekleniyordu: {other:?}"),
        }
    }
    assert_eq!(re_sent, vec![(1, 6, 12), (2, 3, 8)]);

    // Surface düşünce remove, son Nvgui düşünce bye gider.
    drop(img);
    match server.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "remove");
            assert_eq!(arg(&args, "id").and_then(Value::as_u64), Some(1));
        }
        other => panic!("remove bekleniyordu: {other:?}"),
    }
    drop(film);
    match server.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "remove");
            assert_eq!(arg(&args, "id").and_then(Value::as_u64), Some(2));
        }
        other => panic!("remove bekleniyordu: {other:?}"),
    }
    drop(gui);
    match server.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "bye");
            assert_eq!(arg(&args, "chan").and_then(Value::as_u64), Some(7));
        }
        other => panic!("bye bekleniyordu: {other:?}"),
    }
}

#[test]
fn partial_reads_and_server_death_reconnect() {
    let sock = temp_socket_path("reconnect");
    if !run_in_child("partial_reads_and_server_death_reconnect", Some(&sock)) {
        return;
    }
    let sock = child_socket_path();
    let server = FakeServer::start_at(sock.clone(), true, true);
    let gui = Nvgui::connect();
    let _hello = server.recv();
    wait_until(|| gui.is_attached(), "parçalı el sıkışma başarısız");

    let surface = gui.image("a.png");
    let mut buf = Buffer::empty(Rect::new(0, 0, 6, 4));
    surface
        .widget()
        .alt("resim")
        .render(Rect::new(0, 0, 6, 4), &mut buf);
    let _ = server.recv();

    // Sunucudan parçalı bildirim gelsin.
    server.notify(
        vec![
            (Value::from("event"), Value::from("attached")),
            (Value::from("attached"), Value::from(false)),
        ],
        true,
    );
    wait_until(|| !gui.is_attached(), "parçalı attached=false işlenmedi");

    // Tekrar bağlanıp bu kez attached=true iken sunucu ölsün.
    server.notify(
        vec![
            (Value::from("event"), Value::from("attached")),
            (Value::from("attached"), Value::from(true)),
        ],
        true,
    );
    wait_until(|| gui.is_attached(), "parçalı attached=true işlenmedi");
    let _ = gui.changed();
    server.kill();
    wait_until(|| !gui.is_attached(), "sunucu ölünce kopmadı");
    assert!(gui.changed());

    let mut alt_buf = Buffer::empty(Rect::new(0, 0, 6, 3));
    surface
        .widget()
        .alt("resim")
        .render(Rect::new(0, 0, 6, 3), &mut alt_buf);
    let row: String = (0..6)
        .map(|x| alt_buf.cell((x, 1)).unwrap().symbol())
        .collect();
    assert_eq!(row, "resim ");

    // Aynı yolda yeni sunucu açılırsa canlı yüzey tekrar set edilir.
    let server2 = FakeServer::start_at(sock, true, false);
    let _hello2 = server2.recv();
    wait_until(|| gui.is_attached(), "yeniden bağlanamadı");
    match server2.recv() {
        ServerMsg::Call { func, args } => {
            assert_eq!(func, "set");
            assert_eq!(arg(&args, "id").and_then(Value::as_u64), Some(1));
            assert_eq!(arg(&args, "rows").and_then(Value::as_u64), Some(3));
            assert_eq!(arg(&args, "cols").and_then(Value::as_u64), Some(6));
        }
        other => panic!("yeniden bağlanmada set bekleniyordu: {other:?}"),
    }
    drop(surface);
    drop(gui);
}

#[test]
fn exceeding_max_ids_renders_alt() {
    let sock = temp_socket_path("max-ids");
    if !run_in_child("exceeding_max_ids_renders_alt", Some(&sock)) {
        return;
    }
    let server = FakeServer::start_at(child_socket_path(), true, false);
    let gui = Nvgui::connect();
    let _hello = server.recv();
    wait_until(|| gui.is_attached(), "bağlanamadı");

    let _surfaces: Vec<_> = (0..MAX_ID).map(|i| gui.image(format!("{i}.png"))).collect();
    let extra = gui.image("fazla.png");
    let mut buf = Buffer::empty(Rect::new(0, 0, 8, 3));
    extra
        .widget()
        .alt("fazla")
        .render(Rect::new(0, 0, 8, 3), &mut buf);
    let row: String = (0..8).map(|x| buf.cell((x, 1)).unwrap().symbol()).collect();
    assert_eq!(row, " fazla  ");
}
