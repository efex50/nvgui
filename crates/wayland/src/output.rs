//! İki çıktı akışını tek okuyucuda birleştirir. Metin dönüşümü yalnızca istek anında yapılır.
use std::{
    collections::VecDeque,
    io::{self, PipeReader, PipeWriter, Read},
    os::unix::process::ExitStatusExt,
    process::{Command, ExitStatus, Stdio},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rustix::event::{PollFd, PollFlags, poll};

const LIMIT: usize = 64 * 1024;

#[derive(Default)]
struct Ring {
    bytes: VecDeque<u8>,
    status: Option<ExitStatus>,
    error: Option<io::ErrorKind>,
}

#[derive(Clone, Default)]
pub struct ProcessLog(Arc<Mutex<Ring>>);

impl std::fmt::Debug for ProcessLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProcessLog")
    }
}

impl ProcessLog {
    fn lock(&self) -> std::sync::MutexGuard<'_, Ring> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status(&self) -> Option<ExitStatus> {
        self.lock().status
    }

    pub fn text(&self) -> String {
        let (bytes, status, error) = {
            let ring = self.lock();
            (Vec::from(ring.bytes.clone()), ring.status, ring.error)
        };
        let mut text = String::new();
        const MAX_SEQUENCE_CHARS: usize = 4096;
        enum Mode {
            Plain,
            Escape,
            Csi,
            Sequence(usize),
            End(usize),
        }
        use Mode::*;
        let mut mode = Plain;
        for c in String::from_utf8_lossy(&bytes).chars() {
            mode = match (mode, c) {
                (Sequence(n) | End(n), '\x1b') => {
                    if n >= MAX_SEQUENCE_CHARS {
                        Escape
                    } else {
                        End(n + 1)
                    }
                }
                (End(_), '\\') | (Sequence(_) | End(_), '\x07' | '\u{9c}') => Plain,
                (Sequence(_) | End(_), '\n') => {
                    text.push('\n');
                    Plain
                }
                (Sequence(n) | End(n), c) => {
                    if n >= MAX_SEQUENCE_CHARS {
                        if !c.is_control() || c == '\t' {
                            text.push(c);
                        }
                        Plain
                    } else {
                        Sequence(n + 1)
                    }
                }
                (_, '\x1b') => Escape,
                (Escape, '[') | (_, '\u{9b}') => Csi,
                (Escape, ']' | 'P' | '^' | '_' | 'X') | (_, '\u{9d}') => Sequence(0),
                (Escape, ' '..='/') => Escape,
                (Escape, _) | (Csi, '@'..='~') => Plain,
                (Csi, _) => Csi,
                (Plain, c) => {
                    if !c.is_control() || matches!(c, '\n' | '\t') {
                        text.push(c);
                    }
                    Plain
                }
            };
        }
        if let Some(err) = error {
            text.push_str(&format!("\nÇıktı okunamadı ({err:?})"));
        }
        if let Some(status) = status {
            if let Some(sig) = status.signal() {
                text.push_str(&format!("\nSinyal {sig}"));
            }
            if let Some(code) = status.code() {
                text.push_str(&format!("\nÇıkış kodu {code}"));
            }
        }
        text
    }
}

pub struct OutputReader {
    pub log: ProcessLog,
    stop: Option<PipeWriter>,
    thread: Option<JoinHandle<()>>,
}

impl OutputReader {
    /// Soket değil boru: `/dev/stderr`'i yeniden açan betikler sokette `ENXIO` alır.
    pub fn capture(cmd: &mut Command) -> io::Result<Self> {
        let (reader, writer) = io::pipe()?;
        let (stop_reader, stop) = io::pipe()?;
        rustix::io::ioctl_fionbio(&reader, true)?;
        cmd.stdout(Stdio::from(writer.try_clone()?))
            .stderr(Stdio::from(writer));
        let log = ProcessLog::default();
        let dst = log.clone();
        let thread = thread::Builder::new()
            .name("nvgui-output".into())
            .spawn(move || {
                if let Err(e) = pump(reader, &stop_reader, &dst) {
                    dst.lock().error = Some(e.kind());
                }
            })?;
        Ok(Self {
            log,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    pub fn finish(&mut self, status: ExitStatus) {
        self.stop();
        self.log.lock().status = Some(status);
    }

    fn stop(&mut self) {
        // Torun süreç yazma ucunu miras almış olsa bile EOF bekleme.
        drop(self.stop.take());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            self.log.lock().error = Some(io::ErrorKind::Other);
        }
    }
}

impl Drop for OutputReader {
    fn drop(&mut self) {
        self.stop();
    }
}

fn pump(mut reader: PipeReader, stop: &PipeReader, dst: &ProcessLog) -> io::Result<()> {
    /// Durdurulurken boruda birikeni al; durmadan yazan bir torun thread'i tutamasın.
    const LAST_BYTES: usize = 1024 * 1024;
    const LAST_TIME: Duration = Duration::from_millis(200);
    let mut block = [0; 16384];
    let mut drain: Option<(usize, Instant)> = None;
    loop {
        if drain.is_none() {
            let mut fds = [
                PollFd::new(&reader, PollFlags::IN),
                PollFd::new(stop, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
            if !fds[1].revents().is_empty() {
                drain = Some((LAST_BYTES, Instant::now() + LAST_TIME));
            }
        }
        if let Some((left, deadline)) = drain
            && (left == 0 || Instant::now() >= deadline)
        {
            return Ok(());
        }
        match reader.read(&mut block) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                let mut ring = dst.lock();
                let drop_count = (ring.bytes.len() + n).saturating_sub(LIMIT);
                ring.bytes.drain(..drop_count);
                ring.bytes.extend(&block[..n]);
                if let Some((left, _)) = &mut drain {
                    *left = left.saturating_sub(n);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if drain.is_some() {
                    return Ok(());
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(script: &str) -> (ProcessLog, ExitStatus, OutputReader) {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]).stdin(Stdio::null());
        let mut out = OutputReader::capture(&mut cmd).expect("boru");
        let mut child = cmd.spawn().expect("sh");
        drop(cmd);
        let deadline = Instant::now() + Duration::from_secs(40);
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait") {
                break status;
            }
            assert!(Instant::now() < deadline, "süreç çıktıda bloklandı");
            thread::sleep(Duration::from_millis(5));
        };
        let start = Instant::now();
        out.finish(status);
        assert!(start.elapsed() < Duration::from_secs(2), "okuyucu durmadı");
        (out.log.clone(), status, out)
    }

    fn ring_len(log: &ProcessLog) -> (usize, usize) {
        let ring = log.lock();
        (ring.bytes.len(), ring.bytes.capacity())
    }

    #[test]
    fn iki_yuz_mb_cikti_bellegi_buyutmez_ve_bloklamaz() {
        let (log, status, _out) =
            run("head -c 200000000 /dev/zero | tr '\\0' a; echo SON >&2; exit 3");
        assert_eq!(status.code(), Some(3));
        let (len, capacity) = ring_len(&log);
        assert_eq!(len, LIMIT);
        assert!(capacity <= 2 * LIMIT, "halka büyüdü: {capacity}");
        let text = log.text();
        assert!(text.contains("aaSON"));
        assert!(text.ends_with("Çıkış kodu 3"));
    }

    #[test]
    fn kacis_dizileri_ikili_veri_ve_dev_stderr() {
        let (log, _, _out) = run(
            "printf '\\033[31mkırmızı\\033[0m \\033]0;baslik\\007\\377\\000\\r son\\n'; \
             echo yol >/dev/stderr; kill -SEGV $$",
        );
        let text = log.text();
        assert!(text.starts_with("kırmızı \u{fffd} son\nyol\n"), "{text:?}");
        assert!(!text.contains('\x1b') && !text.contains("baslik"));
        assert!(text.ends_with("Sinyal 11"), "{text:?}");
    }

    #[test]
    fn mirasci_torun_okuyucuyu_tutmaz() {
        // Halkayı ebeveyn doldurur; torunun ne kadar yazabildiği yüke bağlıdır.
        let (log, _, _out) = run("head -c 200000 /dev/zero; (exec yes >&2) & sleep 0.1");
        assert_eq!(ring_len(&log).0, LIMIT);
    }

    fn log_text_from(bytes: &[u8]) -> String {
        let log = ProcessLog::default();
        log.lock().bytes.extend(bytes);
        log.text()
    }

    #[test]
    fn yarim_kacis_ve_cift_esc_st_sonraki_ciktiyi_yutmaz() {
        assert_eq!(
            log_text_from(b"\x1b]0;baslik\nError: fatal\n"),
            "\nError: fatal\n"
        );
        assert_eq!(
            log_text_from(b"once\x1b]0;baslik\x1b\x1b\\Error: fatal\n"),
            "onceError: fatal\n"
        );
        assert_eq!(log_text_from(b"\x1b]0;baslik\x1b\nSON\n"), "\nSON\n");

        let mut exact = b"\x1b]".to_vec();
        exact.extend(std::iter::repeat_n(b'x', 4096));
        exact.extend_from_slice(b"Error: fatal\n");
        assert_eq!(log_text_from(&exact), "Error: fatal\n");

        let mut over = b"\x1b]0;".to_vec();
        over.extend(std::iter::repeat_n(b'x', 4100));
        over.extend_from_slice(b"Error: fatal\n");
        assert!(log_text_from(&over).ends_with("Error: fatal\n"));
    }

    #[test]
    fn durdurma_sirasinda_cok_parca_ve_buyuk_boru_drenaj_edilir() {
        use std::{io::Write, sync::mpsc};

        // 1) 32'den fazla küçük parça durdurma sırasında kaybolmamalı.
        let (reader, mut writer) = io::pipe().expect("boru");
        let (stop_reader, stop_writer) = io::pipe().expect("stop borusu");
        rustix::io::ioctl_fionbio(&reader, true).expect("nonblock");
        for i in 0..64u32 {
            write!(writer, "p{i:03} ").expect("yazma");
        }
        writeln!(writer, "KUCUK_SON").expect("son yazma");
        drop(stop_writer);
        let log = ProcessLog::default();
        let log_dst = log.clone();
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let _ = tx.send(pump(reader, &stop_reader, &log_dst));
        });
        let res = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("pump zaman aşımı (küçük parçalar)");
        handle.join().expect("pump thread");
        drop(writer);
        assert!(res.is_ok(), "{res:?}");
        let text = log.text();
        assert!(
            text.contains("p000 ") && text.contains("KUCUK_SON\n"),
            "{text:?}"
        );

        // 2) 512 KiB üstü veri (1 MiB boru) durdurma sırasında son satırı kaybetmemeli.
        let (reader, mut writer) = io::pipe().expect("boru");
        let (stop_reader, stop_writer) = io::pipe().expect("stop borusu");
        rustix::io::ioctl_fionbio(&reader, true).expect("nonblock");
        let actual = match rustix::pipe::fcntl_setpipe_size(&writer, 1024 * 1024) {
            Ok(size) => size,
            // Kullanıcının boru kotası (pipe-user-pages-soft) başka süreçlerce dolu.
            Err(rustix::io::Errno::PERM) => {
                eprintln!("ATLANDI: boru kotası dolu, büyük boru sınanamadı");
                return;
            }
            Err(err) => panic!("boru 1 MiB yapılamadı: {err}"),
        };
        assert!(actual > 32 * 16384, "boru boyutu küçük: {actual}");
        let marker = b"BUYUK_SON\n";
        let fill_len = (640 * 1024).min(actual - marker.len());
        assert!(fill_len > 32 * 16384);
        writer
            .write_all(&vec![b'a'; fill_len])
            .expect("dolgu yazma");
        writer.write_all(marker).expect("son satır yazma");
        drop(stop_writer);
        let log = ProcessLog::default();
        let log_dst = log.clone();
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let _ = tx.send(pump(reader, &stop_reader, &log_dst));
        });
        let res = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("pump zaman aşımı (büyük boru)");
        handle.join().expect("pump thread");
        drop(writer);
        assert!(res.is_ok(), "{res:?}");
        assert!(log.text().ends_with("BUYUK_SON\n"), "son satır kayboldu");
    }
}
