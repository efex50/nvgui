use crate::protocol::remote;
use anyhow::{Context, Result, ensure};
use rustix::process::{Pid, Signal, getppid, set_parent_process_death_signal};
use std::os::unix::process::CommandExt;
use std::process::{self, Child, Command, Stdio};
use std::thread::{self, JoinHandle};

/// SIGKILL'de Drop çalışmaz. exec öncesinde çekirdek ebeveynin ölümünü de izlesin.
pub fn exec(mut args: impl Iterator<Item = String>) -> Result<()> {
    let parent: i32 = args.next().context("üst süreç eksik")?.parse()?;
    set_parent_process_death_signal(Some(Signal::KILL))?;
    ensure!(Pid::as_raw(getppid()) == parent, "üst süreç kapandı");
    let prog = args.next().context("komut eksik")?;
    Err(Command::new(prog).args(args).exec().into())
}

pub fn command(program: &str) -> Command {
    let mut cmd = Command::new("/proc/self/exe");
    cmd.arg("--child")
        .arg(process::id().to_string())
        .arg(program)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd
}

pub fn input(path: &str, pos: f64, hw: bool) -> Command {
    let mut cmd = command("ffmpeg");
    cmd.args([
        "-nostdin",
        "-loglevel",
        "error",
        "-filter_threads",
        "3",
        "-threads",
        "4",
    ]);
    if hw {
        cmd.args(["-hwaccel", "auto"]);
    }
    if pos > 0. {
        cmd.args(["-ss", &format!("{pos:.6}")]);
    }
    source(&mut cmd, path);
    cmd
}

pub fn source(cmd: &mut Command, path: &str) {
    if remote(path) {
        cmd.args([
            "-protocol_whitelist",
            "http,https,tcp,tls,crypto",
            "-rw_timeout",
            "8000000",
        ]);
    } else {
        cmd.args(["-protocol_whitelist", "file,pipe,crypto,subfile"]);
    }
    cmd.args(["-i", path]);
}

#[derive(Default)]
pub struct Jobs {
    children: Vec<Child>,
    threads: Vec<JoinHandle<()>>,
}

impl Jobs {
    pub fn spawn(&mut self, cmd: &mut Command) -> Result<&mut Child> {
        self.children.push(cmd.spawn()?);
        self.children.last_mut().context("süreç açılamadı")
    }
    pub fn run(&mut self, f: impl FnOnce() + Send + 'static) -> Result<()> {
        self.threads.push(thread::Builder::new().spawn(f)?);
        Ok(())
    }
    pub fn failed(&mut self) -> Result<bool> {
        for c in &mut self.children {
            if c.try_wait()?.is_some_and(|s| !s.success()) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    pub fn failed_at(&mut self, index: usize) -> Result<bool> {
        let Some(c) = self.children.get_mut(index) else {
            return Ok(false);
        };
        Ok(c.try_wait()?.is_some_and(|s| !s.success()))
    }
    pub fn pids(&self) -> impl Iterator<Item = u32> + '_ {
        self.children.iter().map(Child::id)
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        for child in &mut self.children {
            if let Err(e) = child.kill()
                && e.kind() != std::io::ErrorKind::InvalidInput
            {
                eprintln!("Alt süreç kapatılamadı: {e}");
            }
            if let Err(e) = child.wait() {
                eprintln!("Alt süreç beklenemedi: {e}");
            }
        }
        for handle in self.threads.drain(..) {
            if handle.join().is_err() {
                eprintln!("Okuyucu beklenmedik biçimde sonlandı");
            }
        }
    }
}
