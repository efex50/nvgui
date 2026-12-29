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
    pub(crate) output: crate::OutputReader,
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
        let mut alive = Vec::new();
        for proc in procs.iter_mut() {
            if !matches!(proc.child.try_wait(), Ok(Some(_))) {
                send_group_signal(proc.pid, Signal::TERM);
                alive.push(proc);
            }
        }
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while !alive.is_empty() && Instant::now() < deadline {
            alive.retain_mut(|proc| !matches!(proc.child.try_wait(), Ok(Some(_))));
            if !alive.is_empty() {
                thread::sleep(Duration::from_millis(20));
            }
        }
        for proc in alive {
            send_group_signal(proc.pid, Signal::KILL);
            let _ = proc.child.wait();
        }
    }
}

fn send_group_signal(pid: Pid, sig: Signal) {
    if let Err(err) = kill_process_group(pid, sig)
        && err != rustix::io::Errno::SRCH
    {
        tracing::warn!(pid = ?pid, signal = ?sig, error = %err, "süreç grubuna sinyal gönderilemedi");
    }
}
