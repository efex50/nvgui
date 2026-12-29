//! İki çıktı akışını tek okuyucuda birleştirir. Metin dönüşümü yalnızca istek anında yapılır.
use std::{
    collections::VecDeque,
    io::{self, PipeReader, PipeWriter, Read},
    os::unix::process::ExitStatusExt,
    process::{Command, ExitStatus, Stdio},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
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
        enum Mode {
            Plain,
            Escape,
            Csi,
            Sequence,
            End,
        }
        use Mode::*;
        let mut mode = Plain;
        for c in String::from_utf8_lossy(&bytes).chars() {
            mode = match (mode, c) {
                (Sequence, '\x1b') => End,
                (End, '\\') | (Sequence | End, '\x07' | '\u{9c}') => Plain,
                (Sequence | End, _) => Sequence,
                (_, '\x1b') => Escape,
                (Escape, '[') | (_, '\u{9b}') => Csi,
                (Escape, ']' | 'P' | '^' | '_' | 'X') | (_, '\u{9d}') => Sequence,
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
    const LAST_READS: usize = 32;
    let mut block = [0; 16384];
    let mut remaining = None;
    loop {
        if remaining.is_none() {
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
                remaining = Some(LAST_READS);
            }
        }
        if let Some(left) = &mut remaining {
            if *left == 0 {
                return Ok(());
            }
            *left -= 1;
        }
        match reader.read(&mut block) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                let mut ring = dst.lock();
                let drop_count = (ring.bytes.len() + n).saturating_sub(LIMIT);
                ring.bytes.drain(..drop_count);
                ring.bytes.extend(&block[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if remaining.is_some() {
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
    use std::time::{Duration, Instant};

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
}
