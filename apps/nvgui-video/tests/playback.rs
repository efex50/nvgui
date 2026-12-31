//! Gerçek üretici, memfd ve FFmpeg. Ses aygıtına hiçbir test bağlanmaz.
use nvgui_core::{
    frame::CpuFrame,
    geometry::Size,
    id::{SurfaceId, SurfaceRef},
};
use nvgui_ipc::server::{CanvasCmd, CanvasEvent, CanvasServer};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const SURF: SurfaceRef = SurfaceRef {
    id: SurfaceId(2),
    generation: 7,
};
const MS: Duration = Duration::from_millis(1);

struct Test {
    server: CanvasServer,
    child: Child,
    dir: TempDir,
    messages: VecDeque<Value>,
    frames: VecDeque<CpuFrame>,
    id: u64,
    seq: u64,
}
impl Drop for Test {
    fn drop(&mut self) {
        let _ = self.server.send(SURF, CanvasCmd::Close);
        let until = Instant::now() + MS * 500;
        while Instant::now() < until {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(MS * 5);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tool(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

impl Test {
    fn new() -> Option<Self> {
        Self::with_hw("none")
    }
    fn with_hw(hw: &str) -> Option<Self> {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
        for name in ["ffmpeg", "ffprobe"] {
            let Some(exe) = tool(name) else {
                eprintln!("ATLANDI: {name} yok");
                return None;
            };
            symlink(exe, d.join(name)).unwrap();
        }
        let server = CanvasServer::bind(d, Arc::new(|| {})).unwrap();
        let socket = server.open(SURF).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_nvgui-video"))
            .args(["--hwaccel", hw])
            .env("NVGUI_CANVAS_SOCKET", socket)
            .env("PATH", d)
            .current_dir(d)
            .spawn()
            .unwrap();
        let mut t = Self {
            dir,
            child,
            server,
            messages: VecDeque::new(),
            frames: VecDeque::new(),
            id: 0,
            seq: 0,
        };
        assert_eq!(t.msg("ready"), t.child.id());
        t.resize(160, 120);
        Some(t)
    }
    fn resize(&self, width: u32, height: u32) {
        self.server
            .send(
                SURF,
                CanvasCmd::Resized {
                    size: Size { width, height },
                    scale: 1.,
                },
            )
            .unwrap();
    }
    fn file(&self, name: &str, args: &[&str]) -> PathBuf {
        let p = self.dir.path().join(name);
        assert!(
            Command::new("timeout")
                .args([
                    "12",
                    "ffmpeg",
                    "-nostdin",
                    "-v",
                    "error",
                    "-filter_threads",
                    "2"
                ])
                .current_dir(self.dir.path())
                .args(args)
                .arg(&p)
                .status()
                .unwrap()
                .success(),
            "{name}"
        );
        p
    }
    fn open(&mut self, p: &Path, pause: bool, speed: f64) {
        self.id += 1;
        self.messages.clear();
        self.frames.clear();
        self.cmd(json!({"open":{"path":p,"pause":pause,"pos":0,"gain":100,"speed":speed}}));
    }
    fn cmd(&mut self, cmd: Value) {
        self.seq += 1;
        self.server
            .send(
                SURF,
                CanvasCmd::Message(
                    serde_json::to_vec(&json!({"v":1,"id":self.id,"seq":self.seq,"cmd":cmd}))
                        .unwrap(),
                ),
            )
            .unwrap();
    }
    fn poll(&mut self) {
        match self.server.try_recv() {
            Some(CanvasEvent::Message(_, raw)) => {
                let m: Value = serde_json::from_slice(&raw).unwrap();
                assert_eq!(m["v"], 1);
                if m["id"] == self.id {
                    self.messages.push_back(m);
                }
            }
            Some(CanvasEvent::Frame(f)) => {
                assert_eq!(f.key.owner, SURF);
                assert_eq!(f.damage[0].width, f.layout.width);
                self.frames.push_back(f);
            }
            Some(CanvasEvent::Failed(_, e)) => panic!("{e}"),
            Some(CanvasEvent::Disconnected(_)) => panic!("bağlantı koptu"),
            _ => thread::sleep(MS),
        }
    }
    fn wait(&mut self, mut condition: impl FnMut(&Self) -> bool) {
        let end = Instant::now() + MS * 5000;
        while !condition(self) {
            assert!(
                Instant::now() < end,
                "bekleme süresi doldu: {:?}",
                self.messages
            );
            self.poll();
        }
    }
    fn msg(&mut self, name: &str) -> Value {
        self.wait(|t| t.messages.iter().any(|m| m["kind"] == name));
        let i = self
            .messages
            .iter()
            .position(|m| m["kind"] == name)
            .unwrap();
        self.messages.remove(i).unwrap()["value"].take()
    }
    fn frame(&mut self) -> CpuFrame {
        self.wait(|t| !t.frames.is_empty());
        self.frames.pop_front().unwrap()
    }
    fn sink(&self) {
        let p = self.dir.path().join("pw-cat");
        fs::write(&p,"#!/usr/bin/python3\nimport os\nwith open('pcm','wb',buffering=0) as f:\n while data:=os.read(0,960): f.write(data)\n").unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

fn pixel(f: &CpuFrame, x: usize, y: usize) -> &[u8] {
    let k = y * f.layout.stride as usize + x * 4;
    &f.pixels[k..k + 3]
}
fn ticks(pid: u32) -> u64 {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .unwrap()
        .split_whitespace()
        .skip(13)
        .take(2)
        .map(|n| n.parse::<u64>().unwrap())
        .sum()
}
fn children(pid: u32) -> Vec<u32> {
    fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .unwrap()
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect()
}

#[test]
fn colors_seek_resize_pause_and_corrupt() {
    let Some(mut t) = Test::new() else { return };
    let bad = t.dir.path().join("bozuk.mkv");
    fs::write(&bad, b"gecersiz").unwrap();
    t.open(&bad, false, 1.);
    assert!(t.msg("error").is_string());
    t.server
        .send(SURF, CanvasCmd::Message(b"{".to_vec()))
        .unwrap();
    t.server
        .send(SURF, CanvasCmd::Message(vec![0; 262145]))
        .unwrap();
    let path = t.file(
        "-Çıtır `touch kabuk`' \".mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=160x90:r=25:d=3,drawbox=color=blue:t=fill:enable='gte(t,1)'",
            "-c:v",
            "ffv1",
        ],
    );
    t.open(&path, true, 1.);
    let red = t.frame();
    assert!(pixel(&red, 80, 60)[2] > 240);
    assert_eq!(pixel(&red, 80, 0), [0, 0, 0]);
    assert_eq!(t.msg("info")["tracks"], json!([]));
    for pos in [0.1, 0.5, 1.2] {
        t.cmd(json!({"seek":{"pos":pos,"relative":false}}));
    }
    assert!(pixel(&t.frame(), 80, 60)[0] > 240);
    t.cmd(json!({"seek":{"pos":-1,"relative":true}}));
    assert!(pixel(&t.frame(), 80, 60)[2] > 240);
    t.resize(240, 180);
    assert_eq!(t.frame().layout.width, 240);
    assert!(pixel(&t.frame(), 120, 90)[2] > 240);
    assert!(!t.dir.path().join("kabuk").exists());
    thread::sleep(MS * 150);
    // Son sarma ve boyutlanmanın gecikmiş iletileri; ölçülen, bundan sonraki sessizlik.
    while t.server.try_recv().is_some() {}
    let pid = t.child.id();
    let total = || ticks(pid) + children(pid).into_iter().map(ticks).sum::<u64>();
    let start = total();
    thread::sleep(MS * 500);
    let delta = total() - start;
    eprintln!("Duraklatma 500 ms, CPU tikleri: {delta}");
    assert!(delta <= 1);
    assert!(t.server.try_recv().is_none());
}

#[test]
fn pts_25_30_60_and_variable() {
    let Some(mut t) = Test::new() else { return };
    for fps in [25, 30, 60, 0] {
        let source = if fps == 0 {
            "testsrc2=s=160x120:r=25:d=2,select='eq(n,0)+eq(n,2)+gte(n,22)'".to_owned()
        } else {
            format!("testsrc2=s=160x120:r={fps}:d=2")
        };
        let p = t.file(
            &format!("{fps}.mkv"),
            &[
                "-f",
                "lavfi",
                "-i",
                &source,
                "-fps_mode",
                "passthrough",
                "-c:v",
                "ffv1",
            ],
        );
        t.open(&p, true, 1.);
        t.frame();
        t.msg("info");
        for (step, n, vfr) in [(1, 1, 0.08), (1, 2, 0.88), (-1, 1, 0.08)] {
            t.messages.clear();
            t.cmd(json!({"step":step}));
            t.frame();
            let target = if fps == 0 { vfr } else { n as f64 / fps as f64 };
            t.wait(|t| {
                t.messages.iter().any(|m| {
                    m["kind"] == "clock"
                        && m["seq"] == t.seq
                        && (m["value"]["pos"].as_f64().unwrap() - target).abs() < 0.002
                })
            });
        }
    }
}

#[test]
fn subtitles_and_chapters() {
    let Some(mut t) = Test::new() else { return };
    fs::write(
        t.dir.path().join("alt.srt"),
        "1\n00:00:00,000 --> 00:00:02,000\nMerhaba dünya!\n",
    )
    .unwrap();
    fs::write(
        t.dir.path().join("meta"),
        ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=500\nEND=1500\ntitle=Bölüm\n",
    )
    .unwrap();
    let path = t.file(
        "a b'c:[x],;.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=black:s=320x240:d=2",
            "-i",
            "alt.srt",
            "-i",
            "meta",
            "-map_chapters",
            "2",
            "-c:v",
            "ffv1",
            "-c:s",
            "srt",
        ],
    );
    t.open(&path, true, 1.);
    let info = t.msg("info");
    assert_eq!(info["tracks"][0]["type"], "sub");
    assert_eq!(info["chapters"][0]["time"], 0.5);
    let white = |f: CpuFrame| f.pixels.chunks_exact(4).filter(|p| p[2] > 90).count();
    assert_eq!(white(t.frame()), 0);
    t.cmd(json!({"subtitle":1}));
    assert!(white(t.frame()) > 10);
    t.cmd(json!({"subtitle":0}));
    assert_eq!(white(t.frame()), 0);
}

#[test]
fn rotation_and_hdr() {
    let Some(mut t) = Test::new() else { return };
    t.file(
        "base.mp4",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=160x80:d=1",
            "-c:v",
            "mpeg4",
        ],
    );
    let p = t.file(
        "90.mp4",
        &["-display_rotation", "90", "-i", "base.mp4", "-c", "copy"],
    );
    t.open(&p, true, 1.);
    let f = t.frame();
    assert_eq!(pixel(&f, 10, 60), [0, 0, 0]);
    assert!(pixel(&f, 80, 5)[2] > 240);
    let p = t.file(
        "hdr.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=gray:s=160x120:d=1,format=yuv420p10le,setparams=color_primaries=bt2020:colorspace=bt2020nc:color_trc=smpte2084",
            "-c:v",
            "ffv1",
        ],
    );
    t.open(&p, true, 1.);
    t.msg("info");
    t.wait(|t| {
        t.frames.iter().any(|f| {
            let r = pixel(f, 80, 60)[2];
            r > 20 && r < 230 && r.abs_diff(128) > 5
        })
    });
}

#[test]
fn cover_and_no_output() {
    let Some(mut t) = Test::new() else { return };
    let p = t.file(
        "kapak.m4a",
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=duration=1",
            "-f",
            "lavfi",
            "-i",
            "color=blue:s=64x64:d=0.04",
            "-map",
            "0:a",
            "-map",
            "1:v",
            "-c:a",
            "aac",
            "-c:v",
            "mjpeg",
            "-disposition:v",
            "attached_pic",
        ],
    );
    t.open(&p, false, 1.);
    assert!(pixel(&t.frame(), 80, 60)[0] > 220);
    assert_eq!(t.msg("info")["tracks"][0]["type"], "audio");
    assert!(t.msg("warning").is_string());
    assert_eq!(t.msg("ended"), true);
    t.open(&p, false, 1.);
    t.msg("ended");
    assert!(!t.messages.iter().any(|m| m["kind"] == "warning"));
}

#[test]
fn gain_tracks_and_parent_death() {
    let Some(mut t) = Test::new() else { return };
    t.sink();
    let p = t.file(
        "iz.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x120:r=30:d=10",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=10",
            "-map",
            "0",
            "-map",
            "1",
            "-map",
            "1",
            "-c:a",
            "pcm_s16le",
            "-c:v",
            "ffv1",
        ],
    );
    t.open(&p, false, 1.);
    assert_eq!(t.msg("info")["tracks"].as_array().unwrap().len(), 2);
    let pcm = t.dir.path().join("pcm");
    t.wait(|_| fs::metadata(&pcm).is_ok_and(|m| m.len() > 20000));
    let pid = t.child.id();
    let ids = children(pid);
    assert!(ids.len() >= 3);
    t.cmd(json!({"gain":0}));
    thread::sleep(MS * 150);
    let data = fs::read(&pcm).unwrap();
    assert!(data[..10000].iter().any(|v| *v != 0));
    assert!(data[data.len() - 5000..].iter().all(|v| *v == 0));
    assert_eq!(children(pid), ids);
    t.cmd(json!({"audio":2}));
    t.wait(|_| children(pid).iter().any(|id| !ids.contains(id)));
    t.wait(|_| fs::metadata(&pcm).is_ok_and(|m| m.len() > 10000) && children(pid).len() >= 3);
    let ids = children(pid);
    t.child.kill().unwrap();
    t.child.wait().unwrap();
    let end = Instant::now() + MS * 2000;
    for id in ids {
        while let Ok(stat) = fs::read_to_string(format!("/proc/{id}/stat")) {
            if stat.contains(") Z ") {
                break;
            }
            assert!(Instant::now() < end, "alt süreç kaldı {id}");
            thread::sleep(MS * 5);
        }
    }
}

#[test]
fn audio_clock_sixty_seconds_at_4x() {
    let Some(mut t) = Test::new() else { return };
    t.sink();
    // Sol yarı kare numarasının onlar ve birler basamağı, sağ yarı yüzler basamağı.
    let p=t.file("saat.mkv",&["-f","lavfi","-i","testsrc2=s=160x120:r=10:d=60,geq=lum='16+if(lt(X,80),2*mod(N,100),20*floor(N/100))':cb=128:cr=128","-f","lavfi","-i","sine=duration=60","-c:a","pcm_s16le","-c:v","ffv1"]);
    t.open(&p, false, 4.);
    let pcm = t.dir.path().join("pcm");
    let mut offsets = vec![];
    let until = Instant::now() + MS * 24000;
    while Instant::now() < until && !t.messages.iter().any(|m| m["kind"] == "ended") {
        t.poll();
        if let Some(f) = t.frames.pop_front()
            && let Ok(data) = fs::metadata(&pcm)
        {
            let read = |x, step: f64| (pixel(&f, x, 50)[2] as f64 * 219. / 255. / step).round();
            let n = read(10, 2.) + 100. * read(100, 20.);
            let elapsed = data.len() as f64 / 192000. - 0.020;
            if elapsed > 0.1 {
                offsets.push((elapsed - n / 40.) * 1000.);
            }
        }
    }
    assert!(t.messages.iter().any(|m| m["kind"] == "ended"));
    assert!(offsets.len() > 540, "{} kare", offsets.len());
    let avg = |slice: &[f64]| slice.iter().sum::<f64>() / slice.len() as f64;
    let drift = (avg(&offsets[..80]) - avg(&offsets[offsets.len() - 80..])).abs();
    offsets.sort_by(|a, b| a.abs().total_cmp(&b.abs()));
    let p95 = offsets[offsets.len() * 95 / 100].abs();
    eprintln!(
        "4x 60 sn, {} kare, mutlak p95 {p95:.1} ms, sürüklenme {drift:.1} ms",
        offsets.len()
    );
    assert!(p95 < 40. && drift < 15.);
}

#[test]
fn bitmap_overlay() {
    let Some(mut t) = Test::new() else { return };
    // PGS altyazısı, 48x16 beyaz dikdörtgen. Alt yazı kodlayıcısına gerek yok.
    let mut data = Vec::new();
    let mut segment = |kind: u8, pts: u32, body: &[u8]| {
        data.extend_from_slice(b"PG");
        data.extend_from_slice(&pts.to_be_bytes());
        data.extend_from_slice(&[0, 0, 0, 0, kind]);
        data.extend_from_slice(&(body.len() as u16).to_be_bytes());
        data.extend_from_slice(body);
    };
    segment(
        22,
        0,
        &[
            0, 160, 0, 120, 16, 0, 0, 128, 0, 0, 1, 0, 1, 0, 0, 0, 20, 0, 40,
        ],
    );
    segment(23, 0, &[1, 0, 0, 0, 0, 0, 0, 160, 0, 120]);
    segment(20, 0, &[0, 0, 1, 235, 128, 128, 255]);
    let mut object = vec![0, 1, 0, 192, 0, 0, 84, 0, 48, 0, 16];
    object.extend([0, 176, 1, 0, 0].repeat(16));
    segment(21, 0, &object);
    segment(128, 0, &[]);
    segment(22, 90000, &[0, 160, 0, 120, 16, 0, 1, 0, 0, 0, 0]);
    segment(128, 90000, &[]);
    fs::write(t.dir.path().join("alt.sup"), data).unwrap();
    let p = t.file(
        "resim.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=black:s=160x120:d=2",
            "-i",
            "alt.sup",
            "-map",
            "0",
            "-map",
            "1",
            "-c:v",
            "ffv1",
            "-c:s",
            "copy",
        ],
    );
    t.open(&p, true, 1.);
    t.msg("info");
    assert_eq!(pixel(&t.frame(), 24, 44), [0, 0, 0]);
    t.cmd(json!({"subtitle":1}));
    t.frame();
    t.cmd(json!({"step":1}));
    assert!(pixel(&t.frame(), 24, 44)[2] > 200);
}

#[test]
fn http_and_local_file_isolation() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };
    let Some(mut t) = Test::new() else { return };
    let p = t.file(
        "film.ts",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=160x120:d=2",
            "-c:v",
            "mpeg2video",
        ],
    );
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let video = fs::read(&p).unwrap();
    let list = format!(
        "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nfile:{}\n#EXT-X-ENDLIST\n",
        p.display()
    );
    thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        scope.spawn(move||{
            let deadline=Instant::now()+MS*12000;
            while Instant::now()<deadline && matches!(rx.try_recv(),Err(std::sync::mpsc::TryRecvError::Empty)){
                let Ok((mut conn,_))=listener.accept() else{thread::sleep(MS*2);continue};
                conn.set_read_timeout(Some(MS*500)).unwrap();
                conn.set_write_timeout(Some(MS*500)).unwrap();
                let mut request=[0;4096];
                let len=conn.read(&mut request).unwrap();
                let (kind,body)=if request[..len].starts_with(b"GET /film.ts "){("video/mp2t",video.as_slice())}
                    else {("application/vnd.apple.mpegurl",list.as_bytes())};
                write!(conn,"HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
                conn.write_all(body).unwrap();
            }
        });
        t.open(Path::new(&format!("http://{addr}/film.ts")), true, 1.);
        assert!(pixel(&t.frame(), 40, 40)[2] > 220);
        t.msg("info");
        t.open(Path::new(&format!("http://{addr}/list.m3u8")), true, 1.);
        assert!(t.msg("error").is_string() && t.frames.is_empty());
        drop(tx);
    });
}

#[test]
fn parallel_probe_and_software_fallback() {
    let Some(mut t) = Test::with_hw("auto") else {
        return;
    };
    let p = t.file(
        "renk.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=160x120:d=1",
            "-c:v",
            "ffv1",
        ],
    );
    // İlk kareye kadar bilgiyi tut; hızlandırıcıyı reddeden sürücüyü taklit et.
    let dir = t.dir.path();
    for (name, body) in [
        (
            "ffprobe",
            "import time\nfor i in range(500):\n if os.path.exists('devam'): break\n time.sleep(0.01)",
        ),
        (
            "ffmpeg",
            "if '-hwaccel' in sys.argv:\n open('denendi','w').close()\n sys.exit(1)",
        ),
    ] {
        fs::rename(dir.join(name), dir.join(format!("real-{name}"))).unwrap();
        fs::write(
            dir.join(name),
            format!(
                "#!/usr/bin/python3\nimport os,sys\n{body}\nos.execv('./real-{name}',sys.argv)\n"
            ),
        )
        .unwrap();
        fs::set_permissions(dir.join(name), fs::Permissions::from_mode(0o700)).unwrap();
    }
    t.open(&p, true, 1.);
    assert!(pixel(&t.frame(), 40, 40)[2] > 220);
    assert!(t.dir.path().join("denendi").exists());
    assert!(!t.messages.iter().any(|m| m["kind"] == "info"));
    fs::write(t.dir.path().join("devam"), []).unwrap();
    assert_eq!(t.msg("info")["duration"], 1.);
}

#[test]
fn bench_reports_metrics() {
    let Some(t) = Test::new() else { return };
    let p = t.file(
        "test.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x120:d=1",
            "-c:v",
            "ffv1",
        ],
    );
    for fmt in [vec![], vec!["--yuv"]] {
        let result = Command::new("timeout")
            .args(["10", env!("CARGO_BIN_EXE_nvgui-video")])
            .args(fmt)
            .args(["--size", "160x120", "--bench"])
            .arg(&p)
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.stderr);
        let text = String::from_utf8(result.stdout).unwrap();
        for key in [
            "ilk_kare_ms=",
            "çözme_fps=",
            "kare=25 ",
            "atılan=",
            "CPU=",
            "tepe_RSS_MiB=",
        ] {
            assert!(text.contains(key), "{text}");
        }
    }
}

#[test]
fn live_resize_and_end() {
    let Some(mut t) = Test::new() else { return };
    let p = t.file(
        "boyut.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x120:r=25:d=2",
            "-c:v",
            "ffv1",
        ],
    );
    t.open(&p, false, 1.);
    t.msg("info");
    t.frame();
    for width in [180, 190, 200, 210, 220] {
        t.resize(width, 150);
    }
    let until = Instant::now() + MS * 4000;
    let mut frames = 0;
    let mut prev = 0;
    while Instant::now() < until && !t.messages.iter().any(|m| m["kind"] == "ended") {
        t.poll();
        if let Some(f) = t.frames.pop_front() {
            assert!(f.seq > prev);
            prev = f.seq;
            if f.layout.width == 220 {
                assert!(f.pixels.chunks_exact(4).any(|p| p[2] > 180));
                frames += 1;
            }
        }
    }
    assert!(frames >= 40, "{frames} kare");
    assert_eq!(t.msg("ended"), true);
    t.cmd(json!({"seek":{"relative":false,"pos":0}}));
    t.cmd(json!({"pause":false}));
    t.frame();
    t.frame();
}

#[test]
fn late_frames_are_counted() {
    use rustix::process::{Pid, Signal, kill_process};
    let Some(mut t) = Test::new() else { return };
    let p = t.file(
        "gecikme.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x120:r=60:d=3",
            "-c:v",
            "ffv1",
        ],
    );
    t.open(&p, false, 1.);
    t.wait(|t| {
        t.messages
            .iter()
            .any(|m| m["kind"] == "clock" && m["value"]["pos"].as_f64().unwrap() > 0.1)
    });
    let pid = Pid::from_raw(t.child.id() as i32).unwrap();
    kill_process(pid, Signal::STOP).unwrap();
    thread::sleep(MS * 260);
    kill_process(pid, Signal::CONT).unwrap();
    t.wait(|t| {
        t.messages
            .iter()
            .any(|m| m["kind"] == "clock" && m["value"]["drops"].as_u64().unwrap() > 0)
    });
    t.cmd(json!({"pause":true}));
    t.wait(|t| {
        t.messages
            .iter()
            .any(|m| m["seq"] == t.seq && m["value"]["pause"] == true)
    });
    t.cmd(json!({"speed":0.25}));
    t.cmd(json!({"pause":false}));
    t.wait(|t| {
        t.messages
            .iter()
            .any(|m| m["seq"] == t.seq && m["value"]["pause"] == false)
    });
}

#[test]
fn audio_media_error_does_not_disable_sink() {
    let Some(mut t) = Test::new() else { return };
    t.sink();
    let short = t.file(
        "kisa_ses.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=160x120:r=25:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=0.4",
            "-c:v",
            "ffv1",
            "-c:a",
            "pcm_s16le",
        ],
    );
    let good = t.file(
        "saglam.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=160x120:r=25:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=2",
            "-c:v",
            "ffv1",
            "-c:a",
            "pcm_s16le",
        ],
    );
    t.open(&short, true, 1.);
    t.msg("info");
    t.frame();
    t.cmd(json!({"seek":{"pos":1.2,"relative":false}}));
    t.wait(|t| {
        t.messages
            .iter()
            .any(|m| m["kind"] == "clock" && m["seq"] == t.seq)
    });
    t.cmd(json!({"pause":false}));
    assert_eq!(t.msg("ended"), true);
    assert!(!t.messages.iter().any(|m| m["kind"] == "warning"));
    let pcm = t.dir.path().join("pcm");
    let _ = fs::remove_file(&pcm);
    t.open(&good, false, 1.);
    t.wait(|_| fs::metadata(&pcm).is_ok_and(|m| m.len() > 20000));
    assert!(!t.messages.iter().any(|m| m["kind"] == "warning"));
}

#[test]
fn audio_sink_failure_falls_back_to_aplay() {
    let Some(mut t) = Test::new() else { return };
    let pw = t.dir.path().join("pw-cat");
    fs::write(&pw, "#!/usr/bin/python3\nimport sys\nsys.exit(1)\n").unwrap();
    fs::set_permissions(pw, fs::Permissions::from_mode(0o700)).unwrap();
    let aplay = t.dir.path().join("aplay");
    fs::write(
        &aplay,
        "#!/usr/bin/python3\nimport os\nwith open('aplay.pcm','wb',buffering=0) as f:\n while data:=os.read(0,960): f.write(data)\n",
    )
    .unwrap();
    fs::set_permissions(aplay, fs::Permissions::from_mode(0o700)).unwrap();
    let good = t.file(
        "saglam.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=160x120:r=25:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=2",
            "-c:v",
            "ffv1",
            "-c:a",
            "pcm_s16le",
        ],
    );
    t.open(&good, false, 1.);
    let pcm = t.dir.path().join("aplay.pcm");
    t.wait(|_| fs::metadata(&pcm).is_ok_and(|m| m.len() > 20000));
    assert!(!t.messages.iter().any(|m| m["kind"] == "warning"));
}

#[test]
fn hw_short_read_falls_back_to_software() {
    let Some(mut t) = Test::with_hw("auto") else {
        return;
    };
    let p = t.file(
        "renk.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=160x120:d=1",
            "-c:v",
            "ffv1",
        ],
    );
    let dir = t.dir.path();
    fs::rename(dir.join("ffmpeg"), dir.join("real-ffmpeg")).unwrap();
    fs::write(
        dir.join("ffmpeg"),
        "#!/usr/bin/python3\nimport os,sys\nif '-hwaccel' in sys.argv:\n open('denendi','w').close()\n sys.stderr.write('nvgui=0\\n')\n sys.stderr.flush()\n sys.stdout.buffer.write(b'x'*10)\n sys.stdout.buffer.flush()\n sys.exit(1)\nos.execv('./real-ffmpeg',sys.argv)\n",
    )
    .unwrap();
    fs::set_permissions(dir.join("ffmpeg"), fs::Permissions::from_mode(0o700)).unwrap();
    t.open(&p, true, 1.);
    assert!(pixel(&t.frame(), 40, 40)[2] > 220);
    assert!(t.dir.path().join("denendi").exists());
    assert!(!t.messages.iter().any(|m| m["kind"] == "error"));
}

#[test]
fn resize_short_read_keeps_old_decoder() {
    let Some(mut t) = Test::new() else { return };
    let p = t.file(
        "boyut.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=160x120:r=25:d=1.5",
            "-c:v",
            "ffv1",
        ],
    );
    let dir = t.dir.path();
    fs::rename(dir.join("ffmpeg"), dir.join("real-ffmpeg")).unwrap();
    fs::write(
        dir.join("ffmpeg"),
        "#!/usr/bin/python3\nimport os,sys\nif any('scale=220:150' in a for a in sys.argv):\n open('boyut_hatasi','w').close()\n sys.stderr.write('nvgui=0\\n')\n sys.stderr.flush()\n sys.stdout.buffer.write(b'x'*10)\n sys.stdout.buffer.flush()\n sys.exit(1)\nos.execv('./real-ffmpeg',sys.argv)\n",
    )
    .unwrap();
    fs::set_permissions(dir.join("ffmpeg"), fs::Permissions::from_mode(0o700)).unwrap();
    t.open(&p, false, 1.);
    t.msg("info");
    t.frame();
    t.resize(220, 150);
    assert_eq!(t.msg("ended"), true);
    assert!(t.dir.path().join("boyut_hatasi").exists());
    assert!(!t.messages.iter().any(|m| m["kind"] == "error"));
}

#[test]
fn step_back_then_resume_or_step_forward() {
    let Some(mut t) = Test::new() else { return };
    let p = t.file(
        "adim.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x120:r=25:d=2",
            "-c:v",
            "ffv1",
        ],
    );
    t.open(&p, true, 1.);
    t.frame();
    t.msg("info");
    t.cmd(json!({"seek":{"pos":0.8,"relative":false}}));
    t.wait(|t| {
        t.messages
            .iter()
            .any(|m| m["kind"] == "clock" && m["seq"] == t.seq)
    });
    t.messages.clear();
    t.cmd(json!({"step":-1}));
    t.cmd(json!({"pause":false}));
    t.wait(|t| {
        t.messages
            .iter()
            .any(|m| m["kind"] == "clock" && m["value"]["pause"] == false)
    });
    let pos = t
        .messages
        .iter()
        .find(|m| m["kind"] == "clock" && m["value"]["pause"] == false)
        .unwrap()["value"]["pos"]
        .as_f64()
        .unwrap();
    assert!(pos >= 0.78, "pos={pos}");
    t.cmd(json!({"pause":true}));
    t.wait(|t| {
        t.messages
            .iter()
            .any(|m| m["kind"] == "clock" && m["seq"] == t.seq)
    });
    t.cmd(json!({"seek":{"pos":1.0,"relative":false}}));
    t.wait(|t| {
        t.messages
            .iter()
            .any(|m| m["kind"] == "clock" && m["seq"] == t.seq)
    });
    t.messages.clear();
    t.cmd(json!({"step":-1}));
    t.cmd(json!({"step":1}));
    t.wait(|t| {
        t.messages
            .iter()
            .any(|m| m["kind"] == "clock" && m["seq"] == t.seq)
    });
    let pos = t
        .messages
        .iter()
        .find(|m| m["kind"] == "clock" && m["seq"] == t.seq)
        .unwrap()["value"]["pos"]
        .as_f64()
        .unwrap();
    assert!(pos > 1.01, "pos={pos}");
}

#[test]
fn audio_only_hw_auto_no_software_warning() {
    let Some(mut t) = Test::with_hw("auto") else {
        return;
    };
    t.sink();
    let p = t.file(
        "ses.m4a",
        &["-f", "lavfi", "-i", "sine=duration=0.5", "-c:a", "aac"],
    );
    let dir = t.dir.path();
    fs::rename(dir.join("ffprobe"), dir.join("real-ffprobe")).unwrap();
    fs::write(
        dir.join("ffprobe"),
        "#!/usr/bin/python3\nimport os,sys,time\ntime.sleep(0.2)\nos.execv('./real-ffprobe',sys.argv)\n",
    )
    .unwrap();
    fs::set_permissions(dir.join("ffprobe"), fs::Permissions::from_mode(0o700)).unwrap();
    t.open(&p, true, 1.);
    t.msg("info");
    t.frame();
    assert!(
        !t.messages
            .iter()
            .any(|m| m["kind"] == "warning" && m["value"] == "Yazılımsal çözücüye geçildi")
    );
}

#[test]
fn hw_auto_waits_past_500ms() {
    let Some(mut t) = Test::with_hw("auto") else {
        return;
    };
    let p = t.file(
        "renk.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=160x120:d=1",
            "-c:v",
            "ffv1",
        ],
    );
    let dir = t.dir.path();
    fs::rename(dir.join("ffmpeg"), dir.join("real-ffmpeg")).unwrap();
    fs::write(
        dir.join("ffmpeg"),
        "#!/usr/bin/python3\nimport os,sys,time\nif '-hwaccel' in sys.argv:\n with open('sayac','a') as f: f.write('1\\n')\n time.sleep(0.65)\nelse:\n open('yazilim','w').close()\nos.execv('./real-ffmpeg',sys.argv)\n",
    )
    .unwrap();
    fs::set_permissions(dir.join("ffmpeg"), fs::Permissions::from_mode(0o700)).unwrap();
    t.open(&p, true, 1.);
    assert!(pixel(&t.frame(), 40, 40)[2] > 220);
    t.msg("info");
    assert!(!t.dir.path().join("yazilim").exists());
    assert_eq!(
        fs::read_to_string(t.dir.path().join("sayac"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(!t.messages.iter().any(|m| m["kind"] == "warning"));
}

#[test]
fn subtitle_failure_before_hw_fallback() {
    let Some(mut t) = Test::with_hw("auto") else {
        return;
    };
    fs::write(
        t.dir.path().join("alt.srt"),
        "1\n00:00:00,000 --> 00:00:01,000\nMerhaba dünya!\n",
    )
    .unwrap();
    let p = t.file(
        "altyazi.mkv",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=black:s=320x240:r=10:d=1",
            "-i",
            "alt.srt",
            "-c:v",
            "ffv1",
            "-c:s",
            "srt",
        ],
    );
    let dir = t.dir.path();
    fs::rename(dir.join("ffmpeg"), dir.join("real-ffmpeg")).unwrap();
    fs::write(
        dir.join("ffmpeg"),
        "#!/usr/bin/python3\nimport os,sys\nif any('subtitles=' in a for a in sys.argv):\n open('altyazi_denendi','w').close()\n sys.exit(1)\nos.execv('./real-ffmpeg',sys.argv)\n",
    )
    .unwrap();
    fs::set_permissions(dir.join("ffmpeg"), fs::Permissions::from_mode(0o700)).unwrap();
    t.open(&p, true, 1.);
    t.msg("info");
    t.frame();
    t.frames.clear();
    t.cmd(json!({"subtitle":1}));
    assert_eq!(t.msg("warning"), "Altyazı açılamadı");
    t.frame();
    assert!(
        !t.messages
            .iter()
            .any(|m| m["kind"] == "warning" && m["value"] == "Yazılımsal çözücüye geçildi")
    );
    assert!(t.dir.path().join("altyazi_denendi").exists());
    // Dosya sonuna yakın temiz sarma (0 kare, çıkış 0) yazılımsal yedeğe düşmemeli.
    t.cmd(json!({"seek":{"pos":0.96,"relative":false}}));
    t.cmd(json!({"pause":false}));
    assert_eq!(t.msg("ended"), true);
    assert!(
        !t.messages
            .iter()
            .any(|m| m["kind"] == "warning" && m["value"] == "Yazılımsal çözücüye geçildi")
    );
}

#[test]
fn local_playlist_isolation() {
    use std::{
        net::TcpListener,
        sync::atomic::{AtomicBool, Ordering},
    };
    let Some(mut t) = Test::new() else { return };
    let p = t.file(
        "film.ts",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=160x120:d=2",
            "-c:v",
            "mpeg2video",
        ],
    );
    let local = t.dir.path().join("yerel.m3u8");
    fs::write(
        &local,
        format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\n{}\n#EXT-X-ENDLIST\n",
            p.display()
        ),
    )
    .unwrap();
    t.open(&local, true, 1.);
    assert!(pixel(&t.frame(), 40, 40)[2] > 220);
    t.msg("info");
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let connected = Arc::new(AtomicBool::new(false));
    let seen = connected.clone();
    let net = t.dir.path().join("ag.m3u8");
    fs::write(
        &net,
        format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nhttp://{addr}/film.ts\n#EXT-X-ENDLIST\n"
        ),
    )
    .unwrap();
    thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        scope.spawn(move || {
            let deadline = Instant::now() + MS * 5000;
            while Instant::now() < deadline
                && matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty))
            {
                if listener.accept().is_ok() {
                    seen.store(true, Ordering::Relaxed);
                    break;
                }
                thread::sleep(MS * 2);
            }
        });
        t.open(&net, true, 1.);
        assert!(t.msg("error").is_string() && t.frames.is_empty());
        drop(tx);
    });
    assert!(!connected.load(Ordering::Relaxed));
}

#[test]
fn subtitle_filename_with_tabs() {
    let Some(mut t) = Test::new() else { return };
    fs::write(
        t.dir.path().join("alt.srt"),
        "1\n00:00:00,000 --> 00:00:02,000\nMerhaba dünya!\n",
    )
    .unwrap();
    let path = t.file(
        "alt\t.mkv\t",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=black:s=320x240:d=2",
            "-i",
            "alt.srt",
            "-c:v",
            "ffv1",
            "-c:s",
            "srt",
            "-f",
            "matroska",
        ],
    );
    t.open(&path, true, 1.);
    assert_eq!(t.msg("info")["tracks"][0]["type"], "sub");
    let white = |f: CpuFrame| f.pixels.chunks_exact(4).filter(|p| p[2] > 90).count();
    assert_eq!(white(t.frame()), 0);
    t.cmd(json!({"subtitle":1}));
    assert!(white(t.frame()) > 10);
}
