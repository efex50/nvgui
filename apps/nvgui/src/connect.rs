//! `nvgui --connect ssh://[kullanıcı@]sunucu[:port]/oturum`
//!
//! Oturum sunucuda yaşar; `nvgui-present` sunucuda çalışır ve penceresini waypipe yerel
//! masaüstüne taşır. Kopan bağlantıda yeni bir pencere açılır, oturum süreçleri değişmez.

use std::fs::DirBuilder;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::cli::{ConnectArgs, validate_session_name};

/// ssh'ın bağlantı hatası için ayırdığı çıkış kodu.
const SSH_LOST: i32 = 255;
const MAX_RETRY_DELAY: Duration = Duration::from_secs(15);

/// Sunucuda programları bulur, oturumu waypipe ortamının dışında başlatır.
/// Son satırı `nvgui=<yol>` olur. 3: waypipe yok, 4: nvgui yok, 5: oturum başlamadı.
const PREPARE: &str = r#"
command -v waypipe >/dev/null 2>&1 || exit 3
found=
for c in "$want" "$(command -v nvgui 2>/dev/null)" "$HOME/opt/nvgui/bin/nvgui" "$HOME/.local/bin/nvgui"; do
  if [ -n "$c" ] && [ -x "$c" ]; then found=$c; break; fi
  # Kullanıcı yolu açıkça verdiyse başkasına düşme.
  if [ -n "$want" ]; then break; fi
done
[ -n "$found" ] || exit 4
"$found" --session "$name" --start </dev/null >&2 || exit 5
printf 'nvgui=%s\n' "$found"
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// `kullanıcı@sunucu` ya da ssh config takma adı.
    pub host: String,
    pub port: Option<u16>,
    pub session: String,
}

/// Parçalar ssh komut satırına girdiği için dar bir karakter kümesi kabul edilir.
pub fn parse_target(url: &str) -> Result<Target> {
    let usage = "beklenen biçim: ssh://[kullanıcı@]sunucu[:port]/oturum";
    let rest = url.strip_prefix("ssh://").context(usage)?;
    let (authority, session) = rest.split_once('/').context(usage)?;
    validate_session_name(session)?;
    let (user, addr) = match authority.rsplit_once('@') {
        Some((user, addr)) => (Some(user), addr),
        None => (None, authority),
    };
    let (host, port) = if let Some(v6) = addr.strip_prefix('[') {
        let (host, tail) = v6.split_once(']').context(usage)?;
        (host, tail.strip_prefix(':'))
    } else {
        match addr.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (addr, None),
        }
    };
    let port = port
        .map(|p| p.parse::<u16>().context("geçersiz port"))
        .transpose()?;
    let clean = |s: &str, extra: &[u8]| {
        !s.is_empty()
            && !s.starts_with('-')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b) || extra.contains(&b))
    };
    if !clean(host, b":%") || !user.is_none_or(|u| clean(u, b"")) {
        bail!("geçersiz kullanıcı veya sunucu adı; {usage}");
    }
    Ok(Target {
        host: user.map_or_else(|| host.to_owned(), |u| format!("{u}@{host}")),
        port,
        session: session.to_owned(),
    })
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

enum Prepared {
    Ready(String),
    /// Sunucuya ulaşılamadı; yeniden denenebilir.
    Unreachable,
}

struct Ssh {
    target: Target,
    control: PathBuf,
}

impl Ssh {
    fn new(target: Target) -> Result<Self> {
        let base = match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => bail!("XDG_RUNTIME_DIR tanımlı değil"),
        };
        let dir = base.join("nvgui/ssh");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .context("ssh denetim dizini oluşturulamadı")?;
        Ok(Self {
            control: dir.join(format!("{}.sock", std::process::id())),
            target,
        })
    }

    /// Parola bir kez sorulsun diye hazırlık ve pencere aynı bağlantıyı paylaşır.
    fn options(&self) -> Vec<String> {
        let mut out = Vec::new();
        for opt in [
            "ControlMaster=auto".to_owned(),
            format!("ControlPath={}", self.control.display()),
            "ControlPersist=60".to_owned(),
            "ServerAliveInterval=5".to_owned(),
            "ServerAliveCountMax=2".to_owned(),
            "ConnectTimeout=10".to_owned(),
        ] {
            out.push("-o".to_owned());
            out.push(opt);
        }
        if let Some(port) = self.target.port {
            out.push("-p".to_owned());
            out.push(port.to_string());
        }
        out
    }

    fn prepare(&self, remote_nvgui: Option<&str>) -> Result<Prepared> {
        let script = format!(
            "want={}\nname={}\n{PREPARE}",
            sh_quote(remote_nvgui.unwrap_or_default()),
            sh_quote(&self.target.session)
        );
        let mut child = Command::new("ssh")
            .args(self.options())
            .arg(&self.target.host)
            .args(["sh", "-s"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("ssh çalıştırılamadı")?;
        if let Some(mut stdin) = child.stdin.take() {
            // Bağlantı kurulamadıysa boru kapanır; asıl neden çıkış kodundadır.
            let _ = stdin.write_all(script.as_bytes());
        }
        let out = child.wait_with_output()?;
        let host = &self.target.host;
        match out.status.code() {
            Some(0) => {}
            Some(SSH_LOST) => return Ok(Prepared::Unreachable),
            Some(3) => bail!("{host} üzerinde waypipe yok (Fedora: sudo dnf install waypipe)"),
            Some(4) => bail!(
                "{host} üzerinde nvgui bulunamadı; zip'i orada ~/opt/nvgui altına açın \
                 ya da yolunu --remote-nvgui ile verin"
            ),
            Some(5) => bail!("{host} üzerindeki oturum başlatılamadı (neden yukarıda)"),
            _ => bail!("{host} hazırlanamadı: {}", out.status),
        }
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .rev()
            .find_map(|l| l.strip_prefix("nvgui=").map(str::to_owned))
            .map(Prepared::Ready)
            .context("sunucudan beklenmeyen yanıt")
    }

    /// Pencere kapanana ya da bağlantı kopana kadar sürer.
    fn present(&self, nvgui: &str) -> Result<Option<i32>> {
        let status = Command::new("waypipe")
            .args(["--no-gpu", "ssh"])
            .args(self.options())
            .arg(&self.target.host)
            .arg(sh_quote(nvgui))
            .args(["--session", &self.target.session])
            .status()
            .context("waypipe çalıştırılamadı")?;
        Ok(status.code())
    }

    fn is_alive(&self) -> bool {
        self.control_command("check")
    }

    fn control_command(&self, op: &str) -> bool {
        Command::new("ssh")
            .args(["-O", op, "-o"])
            .arg(format!("ControlPath={}", self.control.display()))
            .arg(&self.target.host)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

impl Drop for Ssh {
    fn drop(&mut self) {
        self.control_command("exit");
        let _ = std::fs::remove_file(&self.control);
    }
}

pub fn run(args: &ConnectArgs) -> Result<ExitCode> {
    let has_waypipe = Command::new("waypipe")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !has_waypipe {
        bail!("bu bilgisayarda waypipe yok (Fedora: sudo dnf install waypipe)");
    }
    let ssh = Ssh::new(args.target.clone())?;
    let host = &args.target.host;
    let mut connected_before = false;
    let mut delay = Duration::from_secs(1);
    loop {
        match ssh.prepare(args.remote_nvgui.as_deref())? {
            Prepared::Ready(nvgui) => {
                if connected_before {
                    eprintln!("nvgui: {host} ile yeniden bağlanıldı");
                }
                connected_before = true;
                delay = Duration::from_secs(1);
                let code = ssh.present(&nvgui)?;
                // Bağlantı ayaktaysa pencere kapatılmış ya da oturum bitmiştir.
                if code == Some(0) || ssh.is_alive() {
                    let ok = code == Some(0);
                    return Ok(if ok {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    });
                }
                eprintln!("nvgui: {host} bağlantısı koptu, yeniden bağlanılıyor (Ctrl+C bırakır)");
            }
            Prepared::Unreachable if !connected_before => bail!("{host} sunucusuna bağlanılamadı"),
            Prepared::Unreachable => {}
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(MAX_RETRY_DELAY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_rejects_targets() {
        let t = |host: &str, port, session: &str| Target {
            host: host.into(),
            port,
            session: session.into(),
        };
        for (url, want) in [
            ("ssh://sunucu/dev", t("sunucu", None, "dev")),
            (
                "ssh://ali@10.0.0.2:2222/is-1",
                t("ali@10.0.0.2", Some(2222), "is-1"),
            ),
            ("ssh://[fe80::1]:22/a", t("fe80::1", Some(22), "a")),
        ] {
            assert_eq!(parse_target(url).unwrap(), want);
        }
        for bad in [
            "sunucu/dev",
            "ssh://sunucu",
            "ssh://sunucu/",
            "ssh:///dev",
            "ssh://-oProxyCommand=x/dev",
            "ssh://a b/dev",
            "ssh://sunucu/$(id)",
            "ssh://sunucu:99999/dev",
            "ssh://-x@sunucu/dev",
        ] {
            assert!(parse_target(bad).is_err(), "{bad}");
        }
        assert_eq!(sh_quote("a'b"), r"'a'\''b'");
    }
}
