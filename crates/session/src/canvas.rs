//! Canvas üretici süreç yönetimi ve oturum çalışma dizini (`0700`).

use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use nvgui_core::id::SurfaceRef;
use rustix::process::{Pid, Signal, getuid, kill_process_group};

pub(crate) const CLOSE_KILL_DELAY: Duration = Duration::from_secs(2);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(400);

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
    Grace { term_at: Instant },
    TermSent { kill_at: Instant },
    KillSent,
}

/// Kendi süreç grubunda çalışan canvas üreticisi.
pub(crate) struct CanvasProcess {
    child: Child,
    pid: Pid,
    pub(crate) output: nvgui_wayland::OutputReader,
    pub(crate) surface: SurfaceRef,
    close_state: CloseState,
    exited_code: Option<Option<i32>>,
}

impl CanvasProcess {
    pub(crate) fn spawn(
        surface: SurfaceRef,
        argv: &[String],
        cwd: &str,
        socket_path: &Path,
        env: &nvgui_core::ui::Environment,
    ) -> Result<Self, String> {
        let Some((program, args)) = argv.split_first() else {
            return Err("boş argv".to_owned());
        };

        let resolved = resolve_program(program);
        let mut cmd = Command::new(&resolved);
        nvgui_core::drivers::clean(&mut cmd)
            .args(args)
            .stdin(Stdio::null())
            .process_group(0)
            .env("NVGUI_CANVAS_SOCKET", socket_path);

        if !cwd.is_empty() {
            cmd.current_dir(cwd);
        }

        env.apply(&mut cmd);
        let output = nvgui_wayland::OutputReader::capture(&mut cmd).map_err(|e| e.to_string())?;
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

        Ok(Self {
            child,
            pid,
            output,
            surface,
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
                self.output.finish(status);
                Some(code)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(pid = ?self.pid, error = %err, "canvas waitpid hatası");
                self.exited_code = Some(None);

                Some(None)
            }
        }
    }

    pub(crate) fn begin_graceful_stop(&mut self, now: Instant) {
        if self.exited_code.is_some() {
            return;
        }
        if matches!(
            self.close_state,
            CloseState::Running | CloseState::Grace { .. }
        ) {
            // Lider toplanmadan önce gönder ki PGID yeniden kullanılamasın.
            send_group_signal(self.pid, Signal::TERM);
            self.close_state = CloseState::TermSent {
                kill_at: now + CLOSE_KILL_DELAY,
            };
        }
    }

    /// Protokol hatasında üretici nedeni yazıp kendiliğinden çıkabilsin; SIGTERM `term_at`'te gider.
    pub(crate) fn stop_at(&mut self, term_at: Instant) {
        if matches!(self.close_state, CloseState::Running) {
            self.close_state = CloseState::Grace { term_at };
        }
    }

    /// Kapanma merdivenini ilerletir; süreç tamamen toplandıysa `true` döner.
    pub(crate) fn tick_close(&mut self, now: Instant) -> bool {
        if self.exited_code.is_some() {
            return true;
        }
        match self.close_state {
            CloseState::Running => {
                self.begin_graceful_stop(now);
                false
            }
            CloseState::Grace { term_at } => {
                if now >= term_at {
                    self.begin_graceful_stop(now);
                }
                false
            }
            CloseState::TermSent { kill_at } => {
                if !group_has_live_member(self.pid) {
                    self.try_reap().is_some()
                } else {
                    if now >= kill_at {
                        send_group_signal(self.pid, Signal::KILL);
                        self.close_state = CloseState::KillSent;
                    }
                    false
                }
            }
            CloseState::KillSent => !group_has_live_member(self.pid) && self.try_reap().is_some(),
        }
    }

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
            CloseState::Grace { term_at } => Some(term_at),
            CloseState::TermSent { kill_at } => Some(kill_at.min(poll)),
            CloseState::KillSent => Some(poll),
        }
    }

    pub(crate) fn terminate_blocking(&mut self) {
        if self.exited_code.is_some() {
            return;
        }
        // Lider zombi olsa bile PGID henüz serbest değilken önce gruba SIGTERM yolla.
        send_group_signal(self.pid, Signal::TERM);
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while Instant::now() < deadline {
            if !group_has_live_member(self.pid) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        // Lider hâlâ toplanmadığı için PGID geçerlidir; kalan torunları da kapat.
        send_group_signal(self.pid, Signal::KILL);
        let _ = self.child.wait();
        self.exited_code = Some(None);
    }
}

impl Drop for CanvasProcess {
    fn drop(&mut self) {
        if self.exited_code.is_none() {
            self.terminate_blocking();
        }
    }
}

/// Süreç grubunda zombi/ölü olmayan en az bir üye varsa `true` döner.
fn group_has_live_member(pid: Pid) -> bool {
    let target_pgid = pid.as_raw_pid();
    let Ok(entries) = fs::read_dir("/proc") else {
        return true;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // `comm` alanı boşluk ve parantez içerebilir; son `)` sonrası state/ppid/pgrp gelir.
        let Some((_, rest)) = stat.rsplit_once(')') else {
            continue;
        };
        let mut fields = rest.split_whitespace();
        let Some(state) = fields.next() else {
            continue;
        };
        let Some(pgrp) = fields.nth(1) else {
            continue;
        };
        if pgrp.parse::<i32>().ok() == Some(target_pgid) && !matches!(state, "Z" | "X" | "x") {
            return true;
        }
    }
    false
}

fn send_group_signal(pid: Pid, sig: Signal) {
    if let Err(err) = kill_process_group(pid, sig)
        && err != rustix::io::Errno::SRCH
    {
        tracing::warn!(pid = ?pid, signal = ?sig, error = %err, "canvas süreç grubuna sinyal gönderilemedi");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvgui_core::id::SurfaceId;
    use rustix::process::kill_process;

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let seq = DEFAULT_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "nvgui-canvas-{prefix}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("test dizini oluşturulamadı");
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

    struct KillPidGuard(Option<Pid>);

    impl Drop for KillPidGuard {
        fn drop(&mut self) {
            if let Some(pid) = self.0.take() {
                let _ = kill_process(pid, Signal::KILL);
            }
        }
    }

    fn pid_state(pid: i32) -> Option<char> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let (_, rest) = stat.rsplit_once(')')?;
        rest.split_whitespace().next()?.chars().next()
    }

    fn is_pid_running(pid: i32) -> bool {
        pid_state(pid).is_some_and(|s| !matches!(s, 'Z' | 'X' | 'x'))
    }

    fn wait_for(timeout: Duration, desc: &str, mut pred: impl FnMut() -> bool) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("zaman aşımı: {desc}");
    }

    fn read_child_pid(pidfile: &Path) -> i32 {
        let mut parsed = None;
        wait_for(TEST_TIMEOUT, "torun PID dosyası", || {
            parsed = fs::read_to_string(pidfile)
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok())
                .filter(|&p| p > 0);
            parsed.is_some()
        });
        parsed.expect("torun PID okunamadı")
    }

    fn spawn_sh(script: &str, pidfile: &Path) -> CanvasProcess {
        let argv = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            script.to_owned(),
            "_".to_owned(),
            pidfile.to_string_lossy().into_owned(),
        ];
        CanvasProcess::spawn(
            SurfaceRef {
                id: SurfaceId(1),
                generation: 1,
            },
            &argv,
            "",
            Path::new("/tmp/nvgui-canvas-test-unused.sock"),
            &nvgui_core::ui::Environment(Vec::new()),
        )
        .expect("canvas test süreci başlatılamadı")
    }

    #[test]
    fn begin_graceful_stop_terms_descendant_when_leader_is_zombie() {
        let tmp = TempDirGuard::new("graceful-zombie");
        let pidfile = tmp.path().join("child.pid");
        let mut proc = spawn_sh(
            r#"sleep 30 & echo $! > "$1.tmp" && mv "$1.tmp" "$1"; exit 0"#,
            &pidfile,
        );
        let child_pid = read_child_pid(&pidfile);
        let mut guard = KillPidGuard(Pid::from_raw(child_pid));

        let leader_pid = proc.pid.as_raw_pid();
        wait_for(TEST_TIMEOUT, "lider zombi olmadı", || {
            pid_state(leader_pid) == Some('Z')
        });
        assert!(is_pid_running(child_pid));

        proc.begin_graceful_stop(Instant::now());
        wait_for(TEST_TIMEOUT, "torun SIGTERM ile kapanmadı", || {
            !is_pid_running(child_pid)
        });
        guard.0 = None;

        proc.terminate_blocking();
        assert!(proc.exited_code.is_some());
    }

    #[test]
    fn terminate_blocking_kills_term_ignoring_descendant_when_leader_is_zombie() {
        let tmp = TempDirGuard::new("kill-zombie");
        let pidfile = tmp.path().join("child.pid");
        let mut proc = spawn_sh(
            r#"trap "" TERM; sleep 30 & echo $! > "$1.tmp" && mv "$1.tmp" "$1"; exit 0"#,
            &pidfile,
        );
        let child_pid = read_child_pid(&pidfile);
        let mut guard = KillPidGuard(Pid::from_raw(child_pid));

        let leader_pid = proc.pid.as_raw_pid();
        wait_for(TEST_TIMEOUT, "lider zombi olmadı", || {
            pid_state(leader_pid) == Some('Z')
        });
        assert!(is_pid_running(child_pid));

        // begin_graceful_stop lideri toplamamalı ve torun SIGTERM'i yok saydığı için yaşamalı.
        proc.begin_graceful_stop(Instant::now());
        thread::sleep(Duration::from_millis(100));
        assert!(is_pid_running(child_pid));
        assert!(proc.exited_code.is_none());

        proc.terminate_blocking();
        assert!(proc.exited_code.is_some());
        wait_for(TEST_TIMEOUT, "torun SIGKILL ile kapanmadı", || {
            !is_pid_running(child_pid)
        });
        guard.0 = None;
    }

    #[test]
    fn tick_close_keeps_zombie_leader_until_kill_at_and_kills_descendant() {
        let tmp = TempDirGuard::new("tick-close-zombie");
        let pidfile = tmp.path().join("child.pid");
        let mut proc = spawn_sh(
            r#"trap "" TERM; sleep 30 & echo $! > "$1.tmp" && mv "$1.tmp" "$1"; exit 0"#,
            &pidfile,
        );
        let child_pid = read_child_pid(&pidfile);
        let mut guard = KillPidGuard(Pid::from_raw(child_pid));

        let leader_pid = proc.pid.as_raw_pid();
        wait_for(TEST_TIMEOUT, "lider zombi olmadı", || {
            pid_state(leader_pid) == Some('Z')
        });
        assert!(is_pid_running(child_pid));

        let start = Instant::now();
        proc.begin_graceful_stop(start);
        // kill_at öncesi tick_close lideri toplamamalı ve torun hâlâ yaşamalı.
        assert!(!proc.tick_close(start + Duration::from_millis(50)));
        assert!(proc.exited_code.is_none());
        assert!(is_pid_running(child_pid));

        // kill_at sonrası SIGKILL gönderilmeli, torun kapanmalı ve lider toplanmalı.
        let kill_at = start + CLOSE_KILL_DELAY;
        assert!(!proc.tick_close(kill_at));
        assert!(matches!(proc.close_state, CloseState::KillSent));
        wait_for(
            TEST_TIMEOUT,
            "tick_close torunu SIGKILL ile kapatmadı",
            || proc.tick_close(kill_at),
        );
        assert!(proc.exited_code.is_some());
        assert!(!is_pid_running(child_pid));
        guard.0 = None;
    }

    #[test]
    fn try_reap_does_not_kill_descendant_on_normal_exit() {
        let tmp = TempDirGuard::new("reap-normal");
        let pidfile = tmp.path().join("child.pid");
        let mut proc = spawn_sh(
            r#"sleep 30 & echo $! > "$1.tmp" && mv "$1.tmp" "$1"; exit 0"#,
            &pidfile,
        );
        let child_pid = read_child_pid(&pidfile);
        let _guard = KillPidGuard(Pid::from_raw(child_pid));

        wait_for(TEST_TIMEOUT, "lider toplanamadı", || {
            proc.try_reap().is_some()
        });
        thread::sleep(Duration::from_millis(100));
        assert!(is_pid_running(child_pid));
    }
}
