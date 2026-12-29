//! Yüzey başına izole çocuk süreç başlatma, toplama ve kapatma merdiveni.

use std::{
    io,
    os::{fd::OwnedFd, unix::process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use rustix::process::{Pid, PidfdFlags, Signal, kill_process_group, pidfd_open};

use crate::SpawnSpec;

pub(crate) const CLOSE_TERM_DELAY: Duration = Duration::from_secs(3);
pub(crate) const CLOSE_KILL_DELAY: Duration = Duration::from_secs(2);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(400);

enum ClosingPhase {
    Grace { deadline: Instant },
    TermSent { deadline: Instant },
    KillSent,
}

pub(crate) struct ChildProcess {
    pub(crate) output: crate::OutputReader,
    child: Child,
    pid: Pid,
    closing: Option<ClosingPhase>,
    /// Süreç bitince okunur olur; olay döngüsü alana dek burada durur.
    pub(crate) exit_fd: Option<OwnedFd>,
    /// Çıkışı olay döngüsü bildiriyor; değilse yoklanır.
    pub(crate) watched: bool,
}

impl ChildProcess {
    pub(crate) fn spawn(spec: &SpawnSpec, socket_path: &Path) -> Result<Self, String> {
        let Some((program, args)) = spec.argv.split_first() else {
            return Err("boş argv".to_owned());
        };

        let mut cmd = Command::new(program);
        nvgui_core::drivers::clean(&mut cmd)
            .args(args)
            .stdin(Stdio::null())
            // Kendi süreç grubunda başlasın; SIGTERM/SIGKILL yalnızca bu gruba gider.
            .process_group(0)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("GDK_BACKEND", "wayland")
            .env("QT_QPA_PLATFORM", "wayland")
            .env("SDL_VIDEO_DRIVER", "wayland");

        if !spec.cwd.is_empty() {
            cmd.current_dir(&spec.cwd);
        }

        nvgui_core::ui::Environment(spec.env.clone()).apply(&mut cmd);
        let output = crate::OutputReader::capture(&mut cmd).map_err(|e| e.to_string())?;

        // Soket izolasyonu çağıran env tarafından ezilemesin.
        cmd.env("WAYLAND_DISPLAY", socket_path)
            .env_remove("WAYLAND_SOCKET")
            .env_remove("DISPLAY");

        let mut child = cmd.spawn().map_err(|e| format!("{program}: {e}"))?;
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
            output,
            child,
            pid,
            closing: None,
            exit_fd: pidfd_open(pid, PidfdFlags::empty()).ok(),
            watched: false,
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn try_reap(&mut self) -> io::Result<Option<Option<i32>>> {
        Ok(self.child.try_wait()?.map(|status| {
            self.output.finish(status);
            status.code()
        }))
    }

    pub(crate) fn begin_close(&mut self, now: Instant) {
        if self.closing.is_none() {
            self.closing = Some(ClosingPhase::Grace {
                deadline: now + CLOSE_TERM_DELAY,
            });
        }
    }

    pub(crate) fn begin_terminate(&mut self, now: Instant) {
        if matches!(self.closing, None | Some(ClosingPhase::Grace { .. })) {
            send_group_signal(self.pid, Signal::TERM);
            self.closing = Some(ClosingPhase::TermSent {
                deadline: now + CLOSE_KILL_DELAY,
            });
        }
    }

    pub(crate) fn tick_close(&mut self, now: Instant) {
        let next = match self.closing {
            Some(ClosingPhase::Grace { deadline }) if now >= deadline => {
                send_group_signal(self.pid, Signal::TERM);
                Some(ClosingPhase::TermSent {
                    deadline: now + CLOSE_KILL_DELAY,
                })
            }
            Some(ClosingPhase::TermSent { deadline }) if now >= deadline => {
                send_group_signal(self.pid, Signal::KILL);
                Some(ClosingPhase::KillSent)
            }
            _ => None,
        };
        if let Some(phase) = next {
            self.closing = Some(phase);
        }
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        match self.closing {
            Some(ClosingPhase::Grace { deadline }) | Some(ClosingPhase::TermSent { deadline }) => {
                Some(deadline)
            }
            Some(ClosingPhase::KillSent) | None => None,
        }
    }

    /// Yalnızca compositor `Shutdown` sırasında çağrılır; süreç ve süreç grubu bırakılmaz.
    pub(crate) fn terminate_blocking(&mut self) {
        Self::terminate_all_blocking(std::slice::from_mut(self));
    }

    /// Birden çok çocuk süreci paralel olarak SIGTERM -> kısa bekleme -> SIGKILL ile sonlandırır.
    pub(crate) fn terminate_all_blocking(procs: &mut [Self]) {
        let mut alive = Vec::with_capacity(procs.len());
        for proc in procs.iter_mut() {
            // Lider toplanmadan önce PGID geçerlidir; sinyali bekleme/toplama öncesinde gönder.
            send_group_signal(proc.pid, Signal::TERM);
            alive.push(proc);
        }
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        loop {
            alive.retain_mut(|proc| {
                if group_has_live_member(proc.pid()) {
                    true
                } else {
                    let _ = proc.child.wait();
                    false
                }
            });
            if alive.is_empty() || Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        for proc in alive {
            // Lider henüz toplanmadığından PGID sabit; kalan torunlara güvenle SIGKILL gider.
            send_group_signal(proc.pid, Signal::KILL);
            let _ = proc.child.wait();
        }
    }
}

/// `/proc` üzerinde süreç grubunda zombi/ölü olmayan canlı üye var mı kontrol eder.
/// `/proc` okunamazsa `true` döner; böylece erken toplama yerine `SIGKILL` yolu seçilir.
fn group_has_live_member(pgid: u32) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return true;
    };
    let target = pgid.to_string();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, rest)) = stat.rsplit_once(')') else {
            continue;
        };
        let mut fields = rest.split_ascii_whitespace();
        let Some(state) = fields.next() else {
            continue;
        };
        let _ppid = fields.next();
        let Some(pgrp) = fields.next() else {
            continue;
        };
        if pgrp == target && !matches!(state, "Z" | "X" | "x") {
            return true;
        }
    }
    false
}

fn send_group_signal(pid: Pid, sig: Signal) {
    if let Err(err) = kill_process_group(pid, sig)
        && err != rustix::io::Errno::SRCH
    {
        tracing::warn!(pid = ?pid, signal = ?sig, error = %err, "süreç grubuna sinyal gönderilemedi");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    use nvgui_core::geometry::Size;
    use rustix::process::{kill_process, test_kill_process};

    static PROC_TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    struct TestGuard {
        dir: PathBuf,
        leader: Option<Pid>,
        grandchild: Option<Pid>,
    }

    impl TestGuard {
        fn new(prefix: &str) -> Self {
            let id = PROC_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "nvgui-wl-proc-{prefix}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("geçici dizin");
            Self {
                dir,
                leader: None,
                grandchild: None,
            }
        }
    }

    impl Drop for TestGuard {
        fn drop(&mut self) {
            if let Some(pid) = self.grandchild {
                let _ = kill_process(pid, Signal::KILL);
            }
            if let Some(pid) = self.leader {
                let _ = kill_process_group(pid, Signal::KILL);
            }
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn spawn_sh(script: &str, env: Vec<(String, Option<String>)>, sock: &Path) -> ChildProcess {
        ChildProcess::spawn(
            &SpawnSpec {
                argv: vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()],
                cwd: String::new(),
                env,
                size: Size {
                    width: 64,
                    height: 64,
                },
            },
            sock,
        )
        .expect("çocuk süreç başlatılamadı")
    }

    fn wait_file(path: &Path, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Ok(text) = fs::read_to_string(path)
                && !text.trim().is_empty()
            {
                return text;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("dosya oluşmadı: {}", path.display());
    }

    fn is_zombie(pid: i32) -> bool {
        fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|s| {
                s.rsplit_once(')')
                    .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
            })
            .unwrap_or(false)
    }

    fn wait_zombie(pid: i32, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if is_zombie(pid) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("lider süreç zombi olmadı: {pid}");
    }

    fn wait_reaped(pid: i32, timeout: Duration) -> bool {
        let Some(raw) = Pid::from_raw(pid) else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if test_kill_process(raw) == Err(rustix::io::Errno::SRCH) {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    }

    fn wait_dead_or_zombie(pid: i32, timeout: Duration) -> bool {
        let Some(raw) = Pid::from_raw(pid) else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if test_kill_process(raw) == Err(rustix::io::Errno::SRCH) || is_zombie(pid) {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn terminate_all_blocking_zombi_lider_ve_sigterm_dinleyen_torunu_sonlandirir() {
        let mut guard = TestGuard::new("term");
        let pid_file = guard.dir.join("gp.pid");
        let ready_file = guard.dir.join("gp.ready");
        let term_file = guard.dir.join("gp.term");
        let sock = guard.dir.join("unused.sock");
        let child_script = "trap 'echo TERM > \"$TERM_FILE\"; exit 0' TERM; \
                            echo ready > \"$READY_FILE.tmp\" && mv \"$READY_FILE.tmp\" \"$READY_FILE\"; \
                            sleep 30 & wait";
        let env = vec![
            ("CHILD_SCRIPT".to_owned(), Some(child_script.to_owned())),
            ("PID_FILE".to_owned(), Some(pid_file.display().to_string())),
            (
                "READY_FILE".to_owned(),
                Some(ready_file.display().to_string()),
            ),
            (
                "TERM_FILE".to_owned(),
                Some(term_file.display().to_string()),
            ),
        ];
        let mut proc = spawn_sh(
            "sh -c \"$CHILD_SCRIPT\" & echo $! > \"$PID_FILE.tmp\" && mv \"$PID_FILE.tmp\" \"$PID_FILE\"",
            env,
            &sock,
        );
        let leader_raw = proc.pid() as i32;
        guard.leader = Some(proc.pid);

        let gp_raw: i32 = wait_file(&pid_file, Duration::from_secs(5))
            .trim()
            .parse()
            .expect("torun pid sayı olmalı");
        guard.grandchild = Pid::from_raw(gp_raw);
        let _ = wait_file(&ready_file, Duration::from_secs(5));
        wait_zombie(leader_raw, Duration::from_secs(5));

        ChildProcess::terminate_all_blocking(std::slice::from_mut(&mut proc));
        assert!(term_file.exists(), "zombi liderdeki toruna SIGTERM gitmedi");
        assert!(
            wait_reaped(leader_raw, Duration::from_secs(2)),
            "lider toplanmadı"
        );
        assert!(
            wait_dead_or_zombie(gp_raw, Duration::from_secs(2)),
            "torun hâlâ canlı"
        );
    }

    #[test]
    fn terminate_all_blocking_zombi_lider_ve_sigterm_yoksayan_toruna_sigkill_atar() {
        let mut guard = TestGuard::new("kill");
        let pid_file = guard.dir.join("gp.pid");
        let ready_file = guard.dir.join("gp.ready");
        let sock = guard.dir.join("unused.sock");
        let child_script = "trap '' TERM; \
                            echo ready > \"$READY_FILE.tmp\" && mv \"$READY_FILE.tmp\" \"$READY_FILE\"; \
                            exec sleep 30";
        let env = vec![
            ("CHILD_SCRIPT".to_owned(), Some(child_script.to_owned())),
            ("PID_FILE".to_owned(), Some(pid_file.display().to_string())),
            (
                "READY_FILE".to_owned(),
                Some(ready_file.display().to_string()),
            ),
        ];
        let mut proc = spawn_sh(
            "sh -c \"$CHILD_SCRIPT\" & echo $! > \"$PID_FILE.tmp\" && mv \"$PID_FILE.tmp\" \"$PID_FILE\"",
            env,
            &sock,
        );
        let leader_raw = proc.pid() as i32;
        guard.leader = Some(proc.pid);

        let gp_raw: i32 = wait_file(&pid_file, Duration::from_secs(5))
            .trim()
            .parse()
            .expect("torun pid sayı olmalı");
        guard.grandchild = Pid::from_raw(gp_raw);
        let _ = wait_file(&ready_file, Duration::from_secs(5));
        wait_zombie(leader_raw, Duration::from_secs(5));

        let started = Instant::now();
        ChildProcess::terminate_all_blocking(std::slice::from_mut(&mut proc));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(
            wait_reaped(leader_raw, Duration::from_secs(2)),
            "lider toplanmadı"
        );
        assert!(
            wait_dead_or_zombie(gp_raw, Duration::from_secs(2)),
            "toruna SIGKILL gitmedi"
        );
    }

    #[test]
    fn try_reap_normal_cikista_torunu_oldurmez() {
        let mut guard = TestGuard::new("reap");
        let pid_file = guard.dir.join("gp.pid");
        let sock = guard.dir.join("unused.sock");
        let env = vec![("PID_FILE".to_owned(), Some(pid_file.display().to_string()))];
        let mut proc = spawn_sh(
            "(exec sleep 30) & echo $! > \"$PID_FILE.tmp\" && mv \"$PID_FILE.tmp\" \"$PID_FILE\"",
            env,
            &sock,
        );
        let leader_raw = proc.pid() as i32;
        guard.leader = Some(proc.pid);

        let gp_raw: i32 = wait_file(&pid_file, Duration::from_secs(5))
            .trim()
            .parse()
            .expect("torun pid sayı olmalı");
        let gp = Pid::from_raw(gp_raw).expect("geçerli torun pid");
        guard.grandchild = Some(gp);
        wait_zombie(leader_raw, Duration::from_secs(5));

        assert!(matches!(proc.try_reap(), Ok(Some(Some(0)))));
        assert!(
            test_kill_process(gp).is_ok(),
            "normal çıkışta torun öldürülmemeli"
        );
        let _ = kill_process(gp, Signal::KILL);
        assert!(wait_dead_or_zombie(gp_raw, Duration::from_secs(2)));
    }
}
