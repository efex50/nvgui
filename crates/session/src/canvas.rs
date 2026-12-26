//! Canvas üretici süreç yönetimi ve oturum çalışma dizini (`0700`).

use std::fs::{self, DirBuilder, Permissions};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use nvgui_core::id::SurfaceRef;
use rustix::process::{Pid, Signal, getuid, kill_process_group};

pub(crate) const CLOSE_KILL_DELAY: Duration = Duration::from_secs(2);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(400);
const MAX_STDERR_LINE: usize = 4096;

static DEFAULT_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// Çalışma dizinini `0700` izinli olarak hazırlar.
/// Dönüş değeri `(mutlak_yol, oturum_sahipli_mi)`.
pub(crate) fn ensure_runtime_dir(explicit: Option<PathBuf>) -> anyhow::Result<(PathBuf, bool)> {
    let my_uid = getuid().as_raw();
    match explicit {
        Some(path) => {
            let abs = make_absolute(&path)?;
            ensure_private_dir(&abs, my_uid)?;
            Ok((abs, false))
        }
        None => {
            let base = match std::env::var_os("XDG_RUNTIME_DIR") {
                Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("nvgui"),
                _ => PathBuf::from(format!("/tmp/nvgui-{my_uid}")),
            };
            ensure_private_dir(&base, my_uid)?;
            let pid = std::process::id();
            let seq = DEFAULT_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let name = if seq == 0 {
                format!("{pid}")
            } else {
                format!("{pid}-{seq}")
            };
            let dir = base.join(name);
            ensure_private_dir(&dir, my_uid)?;
            Ok((dir, true))
        }
    }
}

fn make_absolute(path: &Path) -> anyhow::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        bail!("çalışma dizini yolu boş olamaz");
    }
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn ensure_private_dir(path: &Path, my_uid: u32) -> anyhow::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("çalışma dizini sembolik bağ olamaz: {}", path.display());
            }
            if !meta.is_dir() {
                bail!("çalışma dizini bir dizin değil: {}", path.display());
            }
            if meta.uid() != my_uid {
                bail!(
                    "çalışma dizini bu kullanıcıya ait değil: {}",
                    path.display()
                );
            }
            if (meta.mode() & 0o777) != 0o700 {
                fs::set_permissions(path, Permissions::from_mode(0o700))
                    .with_context(|| format!("izin 0700 yapılamadı: {}", path.display()))?;
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)
                .with_context(|| format!("dizin oluşturulamadı: {}", path.display()))?;
            let meta = fs::symlink_metadata(path)?;
            if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != my_uid {
                bail!("oluşturulan çalışma dizini geçersiz: {}", path.display());
            }
            if (meta.mode() & 0o777) != 0o700 {
                fs::set_permissions(path, Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(err) => Err(err).with_context(|| format!("dizin okunamadı: {}", path.display())),
    }
}

/// `argv[0]` tek bileşenli bir adsa önce `nvgui` binary'siyle aynı dizinde arar.
pub(crate) fn resolve_program(program: &str) -> PathBuf {
    let p = Path::new(program);
    let is_bare =
        p.components().count() == 1 && matches!(p.components().next(), Some(Component::Normal(_)));
    if is_bare
        && let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(program);
        if sibling.is_file() {
            return sibling;
        }
    }
    PathBuf::from(program)
}

enum CloseState {
    Running,
    TermSent { kill_at: Instant },
    KillSent,
}

/// Kendi süreç grubunda çalışan canvas üreticisi.
pub(crate) struct CanvasProcess {
    child: Child,
    pid: Pid,
    stderr_thread: Option<JoinHandle<()>>,
    close_state: CloseState,
    exited_code: Option<Option<i32>>,
}

impl CanvasProcess {
    pub(crate) fn spawn(
        surface: SurfaceRef,
        argv: &[String],
        cwd: &str,
        socket_path: &Path,
    ) -> Result<Self, String> {
        let Some((program, args)) = argv.split_first() else {
            return Err("boş argv".to_owned());
        };

        let resolved = resolve_program(program);
        let mut cmd = Command::new(&resolved);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .env("NVGUI_CANVAS_SOCKET", socket_path);

        if !cwd.is_empty() {
            cmd.current_dir(cwd);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("{}: {e}", resolved.display()))?;

        let raw_pid = i32::try_from(child.id())
            .ok()
            .filter(|&p| p > 0)
            .and_then(Pid::from_raw);
        let Some(pid) = raw_pid else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{program}: geçersiz pid {}", child.id()));
        };

        let stderr_thread = child.stderr.take().and_then(|stderr| {
            thread::Builder::new()
                .name(format!(
                    "nvgui-canvas-err-{}-{}",
                    surface.id.0, surface.generation
                ))
                .spawn(move || {
                    let mut reader = BufReader::new(stderr);
                    let mut buf = Vec::new();
                    loop {
                        buf.clear();
                        match reader.read_until(b'\n', &mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                if buf.len() > MAX_STDERR_LINE {
                                    buf.truncate(MAX_STDERR_LINE);
                                }
                                let line = String::from_utf8_lossy(&buf);
                                let trimmed = line.trim_end_matches(['\r', '\n']);
                                if !trimmed.is_empty() {
                                    tracing::warn!(
                                        target: "nvgui_canvas_stderr",
                                        surface = ?surface,
                                        "{trimmed}"
                                    );
                                }
                            }
                        }
                    }
                })
                .ok()
        });

        Ok(Self {
            child,
            pid,
            stderr_thread,
            close_state: CloseState::Running,
            exited_code: None,
        })
    }

    pub(crate) fn try_reap(&mut self) -> Option<Option<i32>> {
        if let Some(code) = self.exited_code {
            return Some(code);
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code();
                self.exited_code = Some(code);
                self.join_stderr();
                Some(code)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(pid = ?self.pid, error = %err, "canvas waitpid hatası");
                self.exited_code = Some(None);
                self.join_stderr();
                Some(None)
            }
        }
    }

    pub(crate) fn begin_graceful_stop(&mut self, now: Instant) {
        if self.exited_code.is_some() || self.try_reap().is_some() {
            return;
        }
        if matches!(self.close_state, CloseState::Running) {
            send_group_signal(self.pid, Signal::TERM);
            self.close_state = CloseState::TermSent {
                kill_at: now + CLOSE_KILL_DELAY,
            };
        }
    }

    /// Kapanma merdivenini ilerletir; süreç tamamen toplandıysa `true` döner.
    pub(crate) fn tick_close(&mut self, now: Instant) -> bool {
        if self.try_reap().is_some() {
            return true;
        }
        match self.close_state {
            CloseState::Running => {
                self.begin_graceful_stop(now);
            }
            CloseState::TermSent { kill_at } if now >= kill_at => {
                send_group_signal(self.pid, Signal::KILL);
                self.close_state = CloseState::KillSent;
            }
            CloseState::TermSent { .. } | CloseState::KillSent => {}
        }
        self.try_reap().is_some()
    }

    #[cfg(test)]
    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        if self.exited_code.is_some() {
            return None;
        }
        let poll = Instant::now() + Duration::from_millis(50);
        match self.close_state {
            CloseState::Running => None,
            CloseState::TermSent { kill_at } => Some(kill_at.min(poll)),
            CloseState::KillSent => Some(poll),
        }
    }

    pub(crate) fn terminate_blocking(&mut self) {
        if self.exited_code.is_some() || self.try_reap().is_some() {
            self.join_stderr();
            return;
        }
        send_group_signal(self.pid, Signal::TERM);
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while Instant::now() < deadline {
            if self.try_reap().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        send_group_signal(self.pid, Signal::KILL);
        let _ = self.child.wait();
        self.exited_code = Some(None);
        self.join_stderr();
    }

    fn join_stderr(&mut self) {
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CanvasProcess {
    fn drop(&mut self) {
        if self.exited_code.is_none() {
            self.terminate_blocking();
        } else {
            self.join_stderr();
        }
    }
}

fn send_group_signal(pid: Pid, sig: Signal) {
    if let Err(err) = kill_process_group(pid, sig)
        && err != rustix::io::Errno::SRCH
    {
        tracing::warn!(pid = ?pid, signal = ?sig, error = %err, "canvas süreç grubuna sinyal gönderilemedi");
    }
}
