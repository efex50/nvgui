//! Yüzey başına izole çocuk süreç başlatma, toplama ve kapatma merdiveni.

use std::{
    io,
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use rustix::process::{Pid, Signal, kill_process_group};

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
    child: Child,
    pid: Pid,
    closing: Option<ClosingPhase>,
}

impl ChildProcess {
    pub(crate) fn spawn(spec: &SpawnSpec, socket_path: &Path) -> Result<Self, String> {
        let Some((program, args)) = spec.argv.split_first() else {
            return Err("boş argv".to_owned());
        };

        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // Kendi süreç grubunda başlasın; SIGTERM/SIGKILL yalnızca bu gruba gider.
            .process_group(0)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("GDK_BACKEND", "wayland")
            .env("QT_QPA_PLATFORM", "wayland")
            .env("SDL_VIDEO_DRIVER", "wayland");

        if !spec.cwd.is_empty() {
            cmd.current_dir(&spec.cwd);
        }

        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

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
            child,
            pid,
            closing: None,
        })
    }

    pub(crate) fn try_reap(&mut self) -> io::Result<Option<Option<i32>>> {
        Ok(self.child.try_wait()?.map(|status| status.code()))
    }

    pub(crate) fn begin_close(&mut self, now: Instant) {
        if self.closing.is_none() {
            self.closing = Some(ClosingPhase::Grace {
                deadline: now + CLOSE_TERM_DELAY,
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
        if let Ok(Some(_)) = self.child.try_wait() {
            return;
        }
        send_group_signal(self.pid, Signal::TERM);
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        send_group_signal(self.pid, Signal::KILL);
        let _ = self.child.wait();
    }
}

fn send_group_signal(pid: Pid, sig: Signal) {
    if let Err(err) = kill_process_group(pid, sig)
        && err != rustix::io::Errno::SRCH
    {
        tracing::warn!(pid = ?pid, signal = ?sig, error = %err, "süreç grubuna sinyal gönderilemedi");
    }
}
