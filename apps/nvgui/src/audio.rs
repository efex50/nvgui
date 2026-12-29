//! Uzak oturumun sesi. Sunucuda oturuma özel sanal bir çıkış kurulur ve onun kaydı akışa
//! yazılır; istemcide çalınır. Yerel ses sunucusunun soketi uzağa açılmaz: o, sunucuya
//! mikrofonu da dinletirdi.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use nvgui_ipc::stream::{AUDIO_BYTES_PER_SEC, AUDIO_RATE};

const CHUNK: usize = AUDIO_BYTES_PER_SEC / 50;
/// Bundan uzun sessizlik taşınmaz.
const SILENT_CHUNKS: u32 = 25;
/// Ağ duraklamasından sonra yığılan ses bu süreyi aşarsa eskisi atılır; yoksa gecikme kalıcı olur.
const MAX_QUEUED: usize = AUDIO_BYTES_PER_SEC / 4;
/// Ses sunucusu yokken ya da düşünce yeniden deneme aralığı.
const RESTART_DELAY: Duration = Duration::from_secs(2);

pub fn sink_name(session: &str) -> String {
    format!("nvgui-{session}")
}

fn pactl(args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("pactl")
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
}

/// Oturumun sanal çıkışını kuran modülün numarası.
fn find_module(modules: &str, sink: &str) -> Option<String> {
    let wanted = format!("sink_name={sink}");
    modules.lines().find_map(|line| {
        let mut cols = line.split('\t');
        let (id, name, args) = (cols.next()?, cols.next()?, cols.next()?);
        (name == "module-null-sink" && args.split_whitespace().any(|a| a == wanted))
            .then(|| id.to_owned())
    })
}

fn module(sink: &str) -> std::io::Result<Option<String>> {
    let out = pactl(&["list", "short", "modules"])?;
    if !out.status.success() {
        return Err(std::io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ));
    }
    Ok(find_module(&String::from_utf8_lossy(&out.stdout), sink))
}

/// Sanal çıkışı kaldırır; çalan uygulamalar sunucunun kendi çıkışına döner.
pub fn release(session: &str) {
    let sink = sink_name(session);
    // `exec` öncesi çağrılır; beklememek için ayrı süreç.
    let script = r#"pactl list short modules 2>/dev/null | while read -r id name args; do
  case " $args " in *" sink_name=$1 "*) pactl unload-module "$id";; esac
done"#;
    let _ = Command::new("sh")
        .args(["-c", script, "sh", &sink])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Kaydı arka planda okur; `send` `false` dönünce durur. Ses yoksa pencere sessiz sürer.
pub fn capture(session: String, send: impl Fn(Vec<u8>) -> bool + Send + 'static) {
    std::thread::spawn(move || {
        let sink = sink_name(&session);
        let mut told = false;
        loop {
            let why = match record(&sink, &send) {
                Ok(true) => return,
                Ok(false) => "ses kaydı durdu".to_owned(),
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    eprintln!(
                        "nvgui: ses taşınmıyor: sunucuda pactl ve parec yok \
                         (Fedora: sudo dnf install pulseaudio-utils)"
                    );
                    return;
                }
                Err(e) => e.to_string(),
            };
            if !std::mem::replace(&mut told, true) {
                eprintln!("nvgui: ses şu an taşınamıyor, denenecek: {why}");
            }
            std::thread::sleep(RESTART_DELAY);
        }
    });
}

/// `true`: alıcı kalmadı.
fn record(sink: &str, send: &impl Fn(Vec<u8>) -> bool) -> std::io::Result<bool> {
    if module(sink)?.is_none() {
        let out = pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={sink}"),
            &format!("rate={AUDIO_RATE}"),
            "channels=2",
        ])?;
        if !out.status.success() {
            return Err(std::io::Error::other(
                String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            ));
        }
    }
    let mut child = Command::new("parec")
        .args(["--raw", "--format=s16le", "--channels=2"])
        .arg(format!("--rate={AUDIO_RATE}"))
        .args(["--latency-msec=20", "--client-name=nvgui"])
        .arg(format!("--device={sink}.monitor"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut done = false;
    if let Some(mut out) = child.stdout.take() {
        let mut silent = 0;
        let mut buf = vec![0u8; CHUNK];
        while out.read_exact(&mut buf).is_ok() {
            silent = if buf.iter().all(|b| *b == 0) {
                silent + 1
            } else {
                0
            };
            if silent <= SILENT_CHUNKS && !send(buf.clone()) {
                done = true;
                break;
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(done)
}

#[derive(Default)]
struct Queue {
    bytes: VecDeque<u8>,
    closed: bool,
}

impl Queue {
    fn push(&mut self, pcm: &[u8]) {
        if pcm.len() > MAX_QUEUED {
            // Büyük parça kuyruk kapasitesini şişirmesin; örnek çiftleri bölünmesin.
            let keep = MAX_QUEUED & !3;
            self.bytes.clear();
            self.bytes.extend(&pcm[pcm.len() - keep..]);
        } else {
            self.bytes.extend(pcm);
            if self.bytes.len() > MAX_QUEUED {
                // Örnek çiftleri bölünmesin.
                let extra = (self.bytes.len() - MAX_QUEUED / 2) & !3;
                self.bytes.drain(..extra);
            }
        }
        if self.bytes.capacity() > MAX_QUEUED * 4 {
            self.bytes.shrink_to(MAX_QUEUED);
        }
    }
}

/// İstemcideki çalıcı; kendi thread'inde yazar, pencereyi bekletmez.
pub struct Player {
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl Player {
    pub fn start() -> Self {
        let queue = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let shared = Arc::clone(&queue);
        std::thread::spawn(move || play(&shared));
        Self { queue }
    }

    pub fn push(&self, pcm: Vec<u8>) {
        if let Ok(mut q) = self.queue.0.lock() {
            q.push(&pcm);
            self.queue.1.notify_one();
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Ok(mut q) = self.queue.0.lock() {
            q.closed = true;
            self.queue.1.notify_one();
        }
    }
}

fn spawn_player() -> std::io::Result<Child> {
    let rate = format!("--rate={AUDIO_RATE}");
    let pacat = Command::new("pacat")
        .args(["--playback", "--raw", "--format=s16le", "--channels=2"])
        .args([
            &rate,
            "--latency-msec=60",
            "--client-name=nvgui",
            "--stream-name=nvgui",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn();
    match pacat {
        Err(e) if e.kind() == ErrorKind::NotFound => Command::new("pw-cat")
            .args(["--playback", "--raw", "--format=s16", "--channels=2"])
            .args([&rate, "--latency=60ms", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn(),
        other => other,
    }
}

fn play(shared: &(Mutex<Queue>, Condvar)) {
    let (lock, ready) = shared;
    let mut child: Option<Child> = None;
    let mut retry_at = Instant::now();
    loop {
        let pcm: Vec<u8> = {
            let Ok(q) = lock.lock() else { break };
            let Ok(mut q) = ready.wait_while(q, |q| q.bytes.is_empty() && !q.closed) else {
                break;
            };
            if q.closed {
                break;
            }
            let n = q.bytes.len().min(CHUNK);
            q.bytes.drain(..n).collect()
        };
        if child.is_none() && Instant::now() >= retry_at {
            match spawn_player() {
                Ok(c) => {
                    // Boru büyükse yığılan ses kuyrukta görünmez ve atılamaz.
                    if let Some(pipe) = &c.stdin {
                        let _ = rustix::pipe::fcntl_setpipe_size(pipe, 4096);
                    }
                    child = Some(c);
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    eprintln!(
                        "nvgui: ses çalınamıyor: bu bilgisayarda pacat ve pw-cat yok \
                         (Fedora: sudo dnf install pulseaudio-utils)"
                    );
                    return;
                }
                Err(e) => {
                    eprintln!("nvgui: ses çalınamıyor: {e}");
                    return;
                }
            }
        }
        let failed = child
            .as_mut()
            .and_then(|c| c.stdin.as_mut())
            .is_some_and(|pipe| pipe.write_all(&pcm).is_err());
        if failed {
            retry_at = Instant::now() + RESTART_DELAY;
            stop(&mut child);
        }
    }
    stop(&mut child);
}

fn stop(child: &mut Option<Child>) {
    if let Some(mut c) = child.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_the_session_sink() {
        let list = "1\tmodule-null-sink\tsink_name=nvgui-is2 rate=48000\t\n\
                    7\tmodule-null-sink\tsink_name=nvgui-is rate=48000 channels=2\t\n\
                    9\tmodule-x\tsink_name=nvgui-y\t\n";
        assert_eq!(find_module(list, "nvgui-is").as_deref(), Some("7"));
        assert_eq!(find_module(list, "nvgui-y"), None);
        assert_eq!(find_module("", "nvgui-0"), None);
    }

    #[test]
    fn stalled_audio_is_trimmed_on_sample_boundary() {
        let mut q = Queue::default();
        for _ in 0..100 {
            q.push(&[7; CHUNK]);
        }
        assert!(q.bytes.len() <= MAX_QUEUED && q.bytes.len() % 4 == 0);
    }

    #[test]
    fn huge_audio_chunk_does_not_bloat_queue_capacity() {
        let mut q = Queue::default();
        q.push(&vec![5u8; 2 << 20]);
        assert!(q.bytes.len() <= MAX_QUEUED);
        assert!(q.bytes.len() % 4 == 0);
        assert!(q.bytes.capacity() <= MAX_QUEUED * 4);
    }
}
