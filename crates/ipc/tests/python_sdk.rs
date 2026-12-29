//! Python SDK'sı (`python/nvgui_canvas`) gerçek `CanvasServer`'a karşı.

use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nvgui_core::frame::CpuFrame;
use nvgui_core::geometry::Size;
use nvgui_core::id::{SurfaceId, SurfaceRef};
use nvgui_core::input::{KeyEvent, Modifiers};
use nvgui_ipc::canvas::{Pointer, PointerKind, Scroll};
use nvgui_ipc::server::{CanvasCmd, CanvasEvent, CanvasServer};

const WAIT: Duration = Duration::from_secs(10);

// Her olayı görünür bir renk ve Lua iletisiyle geri bildirir.
const SCRIPT: &str = r#"
import os
from nvgui_canvas import Canvas, Painter

before = len(os.listdir("/proc/self/fd"))
with Canvas() as canvas:
    color = (10, 20, 30)
    for ev in canvas.events():
        if ev.type == "pointer":
            canvas.send_message(f"pointer {ev.kind} {int(ev.x)} {int(ev.y)} {ev.button} {ev.shift}")
            color = (200, 0, 0)
        elif ev.type == "scroll":
            canvas.send_message(f"scroll {int(ev.dy)}")
        elif ev.type == "focus":
            canvas.send_message(f"focus {ev.focused}")
        elif ev.type == "key":
            canvas.send_message(f"key {ev.key} {ev.text} {ev.pressed}")
        elif ev.type == "message":
            canvas.reply(ev, b"yanit:" + ev.data) if ev.request else canvas.send_message(ev.data)
        elif ev.type not in ("configure", "visible"):
            continue
        buf = canvas.acquire(timeout=5)
        if buf is not None:
            Painter.for_canvas(canvas, buf).clear(color)
            canvas.commit()
assert len(os.listdir("/proc/self/fd")) == before, "FD sızıntısı"
"#;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("nvgui-py-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Producer(Child);

impl Producer {
    fn spawn(script: &str, socket: &Path) -> Self {
        let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../python");
        Self(
            Command::new("python3")
                .args(["-c", script])
                .env("PYTHONPATH", sdk)
                .env("PYTHONDONTWRITEBYTECODE", "1")
                .env("NVGUI_CANVAS_SOCKET", socket)
                .stderr(Stdio::inherit())
                .spawn()
                .expect("python3 gerekli"),
        )
    }

    fn wait_exit(&mut self) -> Option<i32> {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status.code();
            }
            assert!(Instant::now() < deadline, "üretici çıkmadı");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn next(server: &CanvasServer) -> CanvasEvent {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(ev) = server.try_recv() {
            return ev;
        }
        assert!(Instant::now() < deadline, "olay gelmedi");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn frame(server: &CanvasServer, size: Size, rgb: [u8; 3]) -> CpuFrame {
    loop {
        match next(server) {
            CanvasEvent::Frame(f)
                if f.layout.width == size.width
                    && f.layout.height == size.height
                    && f.pixels[..3] == rgb =>
            {
                assert!(
                    f.pixels
                        .chunks_exact(4)
                        .all(|p| p == [rgb[0], rgb[1], rgb[2], 255])
                );
                return f;
            }
            CanvasEvent::Failed(_, why) => panic!("surface başarısız: {why}"),
            CanvasEvent::Disconnected(_) => panic!("üretici koptu"),
            _ => {}
        }
    }
}

fn message(server: &CanvasServer) -> Vec<u8> {
    loop {
        match next(server) {
            CanvasEvent::Message(_, data) => return data,
            CanvasEvent::Failed(_, why) => panic!("surface başarısız: {why}"),
            CanvasEvent::Disconnected(_) => panic!("üretici koptu"),
            _ => {}
        }
    }
}

#[test]
fn python_producer_full_cycle() {
    let dir = Dir::new("cycle");
    let server = CanvasServer::bind(&dir.0, Arc::new(|| {})).unwrap();
    let surface = SurfaceRef {
        id: SurfaceId(1),
        generation: 1,
    };
    let socket = server.open(surface).unwrap();
    let mut producer = Producer::spawn(SCRIPT, &socket);
    assert!(matches!(next(&server), CanvasEvent::Connected(s) if s == surface));
    assert!(server.wants_input(surface));
    let send = |cmd| server.send(surface, cmd).unwrap();

    let small = Size {
        width: 40,
        height: 30,
    };
    send(CanvasCmd::Resized {
        size: small,
        scale: 1.0,
    });
    send(CanvasCmd::Visible(true));
    frame(&server, small, [10, 20, 30]);

    let mods = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    send(CanvasCmd::Pointer(Pointer {
        kind: PointerKind::Press,
        x: 3.0,
        y: 4.0,
        button: 0x110,
        mods,
    }));
    assert_eq!(message(&server), b"pointer press 3 4 left True");
    frame(&server, small, [200, 0, 0]);

    send(CanvasCmd::Scroll(Scroll {
        x: 1.0,
        y: 1.0,
        dx: 0.0,
        dy: 40.0,
        mods: Modifiers::default(),
    }));
    assert_eq!(message(&server), b"scroll 40");
    send(CanvasCmd::Focus(true));
    assert_eq!(message(&server), b"focus True");
    send(CanvasCmd::Key(KeyEvent {
        evdev: 30,
        keysym: "a".into(),
        text: Some("a".into()),
        modifiers: Modifiers::default(),
        pressed: true,
        repeat: false,
    }));
    assert_eq!(message(&server), b"key a a True");
    send(CanvasCmd::Message(b"\0nvgui-req:3\nsoru".to_vec()));
    assert_eq!(message(&server), b"\0nvgui-res:3\nyanit:soru");

    // Art arda boyutlanma: eski tamponlar bırakılıp yenileri istenir.
    let big = Size {
        width: 300,
        height: 200,
    };
    send(CanvasCmd::Resized {
        size: big,
        scale: 2.0,
    });
    frame(&server, big, [200, 0, 0]);

    send(CanvasCmd::Close);
    assert_eq!(producer.wait_exit(), Some(0));
}

#[test]
fn corrupted_server_frame_is_an_exception_not_a_crash() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    let dir = Dir::new("corrupt");
    let socket = dir.0.join("s.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let script = r#"
import sys
from nvgui_canvas import Canvas, ProtocolError
try:
    Canvas()
except ProtocolError:
    sys.exit(7)
"#;
    let mut producer = Producer::spawn(script, &socket);
    let (mut stream, _) = listener.accept().unwrap();
    let mut hello = [0u8; 4];
    stream.read_exact(&mut hello).unwrap();
    stream.write_all(&[2, 0, 0, 0, 0xc1, 0xc1]).unwrap();
    assert_eq!(producer.wait_exit(), Some(7));
}
