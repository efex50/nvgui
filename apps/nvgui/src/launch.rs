//! Kalıcı oturumların dizini, kilidi ve başlatılması.
//!
//! Dosyalar `$XDG_RUNTIME_DIR` yerine `$XDG_STATE_HOME/nvgui/sessions/<ad>` altındadır:
//! çalışma dizini son oturum kapanınca (ör. SSH koptuğunda) silinir, kalıcı oturum yaşamalıdır.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rustix::fs::{FlockOperation, flock};

use crate::cli::{SessionArgs, SessionMode, validate_session_name};
use crate::{audio, headless, relay};

const START_TIMEOUT: Duration = Duration::from_secs(15);

pub struct SessionPaths {
    pub dir: PathBuf,
    /// `nvgui-present`'in bağlandığı soket.
    pub present: PathBuf,
    /// Terminalden bağlanmak için nvim'in kendi soketi.
    pub nvim: PathBuf,
    log: PathBuf,
}

impl SessionPaths {
    fn root() -> Result<PathBuf> {
        let state = match std::env::var_os("XDG_STATE_HOME") {
            Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir),
            _ => PathBuf::from(std::env::var_os("HOME").context("HOME tanımlı değil")?)
                .join(".local/state"),
        };
        Ok(state.join("nvgui/sessions"))
    }

    fn new(name: &str) -> Result<Self> {
        validate_session_name(name)?;
        let dir = Self::root()?.join(name);
        Ok(Self {
            present: dir.join("present.sock"),
            nvim: dir.join("nvim.sock"),
            log: dir.join("log"),
            dir,
        })
    }

    fn create(&self) -> Result<()> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .with_context(|| format!("{} oluşturulamadı", self.dir.display()))
    }

    /// Oturum başına tek sunucu. Kilit süreç ölünce çekirdek tarafından bırakılır.
    pub fn lock(&self) -> Result<File> {
        self.create()?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(self.dir.join("lock"))
            .context("oturum kilidi açılamadı")?;
        if flock(&file, FlockOperation::NonBlockingLockExclusive).is_err() {
            bail!("bu adda bir oturum zaten çalışıyor");
        }
        Ok(file)
    }

    fn is_running(&self) -> bool {
        if !self.present.exists() {
            return false;
        }
        let Ok(file) = File::open(self.dir.join("lock")) else {
            return false;
        };
        flock(&file, FlockOperation::NonBlockingLockShared).is_err()
    }
}

pub fn run(args: SessionArgs) -> Result<ExitCode> {
    if args.mode == SessionMode::List {
        return list();
    }
    let paths = SessionPaths::new(&args.name)?;
    if args.mode == SessionMode::Headless {
        let name = args.name.clone();
        let result = headless::run(args, &paths);
        audio::release(&name);
        return result;
    }
    if let SessionMode::Relay { version, audio } = &args.mode {
        if *version != relay::version() {
            return Ok(ExitCode::from(relay::EXIT_VERSION));
        }
        if !paths.is_running()
            && let Err(err) = start_server(&args, &paths)
        {
            eprintln!("nvgui: {err:#}");
            return Ok(ExitCode::from(relay::EXIT_START_FAILED));
        }
        return relay::run(&paths.present, audio.then_some(&args.name));
    }
    if paths.is_running() {
        if !args.files.is_empty() {
            eprintln!("nvgui: oturum zaten açık, dosya argümanları yok sayıldı");
        }
    } else {
        start_server(&args, &paths)?;
    }
    if args.mode == SessionMode::Start {
        return Ok(ExitCode::SUCCESS);
    }
    // Ses en son uzağa gidiyorduysa yeniden buradan çalsın.
    audio::release(&args.name);
    let err = match args.mode {
        SessionMode::Tty => Command::new(&args.nvim_prog)
            .arg("--server")
            .arg(&paths.nvim)
            .arg("--remote-ui")
            .exec(),
        _ => {
            let mut cmd = sibling("nvgui-present");
            if args.fullscreen {
                cmd.arg("--fullscreen");
            }
            if args.clipboard {
                cmd.arg("--clipboard");
            }
            cmd.arg(&paths.present).exec()
        }
    };
    Err(err).context("oturuma bağlanacak program çalıştırılamadı")
}

/// Aynı klasördeki programı, yoksa `PATH`'tekini kullanır.
pub fn sibling(name: &str) -> Command {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(name)))
        .filter(|path| path.exists());
    Command::new(beside.unwrap_or_else(|| PathBuf::from(name)))
}

fn start_server(args: &SessionArgs, paths: &SessionPaths) -> Result<()> {
    paths.create()?;
    // Çalışan sunucu yoksa bayat soketi sil; kilidi spawn öncesi bırak.
    if let Ok(file) = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(paths.dir.join("lock"))
        && flock(&file, FlockOperation::NonBlockingLockExclusive).is_ok()
    {
        let _ = fs::remove_file(&paths.present);
        drop(file);
    }
    let log = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&paths.log)
        .context("oturum günlüğü açılamadı")?;
    let mut cmd = Command::new(std::env::current_exe().context("program yolu bulunamadı")?);
    cmd.args(["--headless", "--session", &args.name])
        .args(["--font", &args.font_family])
        .args(["--font-size", &args.font_size.to_string()])
        .args(["--nvim", &args.nvim_prog]);
    if args.clean {
        cmd.arg("--clean");
    }
    cmd.arg("--").args(&args.files);
    // Aktarım açılınca uygulamalar bu adla kurulan sanal çıkışı bulur; yoksa varsayılan çalar.
    let sink = audio::sink_name(&args.name);
    cmd.env("PULSE_SINK", &sink).env("PIPEWIRE_NODE", &sink);
    cmd.stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // SAFETY: `setsid` async-signal-safe'tir; fork ile exec arasında başka iş yapılmaz.
    // Böylece terminal veya SSH kapanınca oturum SIGHUP almaz.
    unsafe {
        cmd.pre_exec(|| {
            rustix::process::setsid()?;
            Ok(())
        });
    }
    let mut child = cmd.spawn().context("oturum başlatılamadı")?;
    let deadline = Instant::now() + START_TIMEOUT;
    while !paths.is_running() {
        if let Some(status) = child.try_wait()? {
            let log = fs::read_to_string(&paths.log).unwrap_or_default();
            bail!("oturum başlatılamadı ({status}):\n{}", log.trim_end());
        }
        if Instant::now() > deadline {
            bail!(
                "oturum {} saniyede hazır olmadı; günlük: {}",
                START_TIMEOUT.as_secs(),
                paths.log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

fn list() -> Result<ExitCode> {
    let entries = match fs::read_dir(SessionPaths::root()?) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ExitCode::SUCCESS),
        Err(e) => return Err(e).context("oturum dizini okunamadı"),
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|name| SessionPaths::new(name).is_ok_and(|p| p.is_running()))
        .collect();
    names.sort();
    for name in names {
        println!("{name}");
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn is_running_checks_lock_without_connecting_to_socket() {
        let dir = std::env::temp_dir().join(format!("nvgui-launch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = SessionPaths {
            present: dir.join("present.sock"),
            nvim: dir.join("nvim.sock"),
            log: dir.join("log"),
            dir: dir.clone(),
        };

        let lock = paths.lock().unwrap();
        assert!(!paths.is_running());

        let listener = UnixListener::bind(&paths.present).unwrap();
        listener.set_nonblocking(true).unwrap();
        assert!(paths.is_running());
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);

        drop(lock);
        // Koşut testlerin fork'ladığı çocuklar kilidi exec'e dek kısa süre taşır.
        let end = Instant::now() + Duration::from_secs(2);
        while paths.is_running() {
            assert!(
                Instant::now() < end,
                "kilit bırakıldı ama oturum çalışıyor görünüyor"
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        drop(listener);
        let _ = fs::remove_dir_all(&dir);
    }
}
