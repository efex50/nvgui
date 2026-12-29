//! `nvgui --connect [kullanıcı@]sunucu[:port][/oturum]`
//!
//! Oturum sunucuda yaşar. İki yol vardır:
//!
//! - **Tam:** Pencere burada açılır; sunucudaki `nvgui --relay` kare farklarını ssh'ten yollar
//!   (`bridge.rs`, `relay.rs`). Sunucuda nvgui gerekir. Sunucudaki sürüm farklıysa pencere
//!   sunucuda çalışır ve waypipe ile taşınır; o zaman iki uçta da waypipe gerekir.
//! - **Düz:** Sunucuda yalnızca `nvim` ve `sh` yeter (nvssh'ın yöntemi). Ekransız nvim'in soketi
//!   ssh ile buraya taşınır, pencereyi yerel nvgui çizer; gömülü uygulama yoktur.
//!
//! Kopan bağlantı yeniden kurulur, oturum süreçleri değişmez.

use std::fs::DirBuilder;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::bridge::{Bridge, Outcome};
use crate::cli::{ConnectArgs, validate_session_name};
use crate::relay;

/// ssh'ın bağlantı hatası için ayırdığı çıkış kodu.
const SSH_LOST: i32 = 255;
const MAX_RETRY_DELAY: Duration = Duration::from_secs(15);
/// Paylaşılan bağlantıda ilk yanıt için süre; aşılırsa bağlantı ölü sayılır.
const SILENCE: Duration = Duration::from_secs(3);
const DEFAULT_SESSION: &str = "0";

/// Hazırlık ve listeleme betiklerinin ortak başı. Etkileşimsiz ssh kabuğunun PATH'i dardır.
const COMMON: &str = r#"
PATH="$PATH:$HOME/.local/bin:$HOME/bin:/usr/local/bin"
plain="${XDG_STATE_HOME:-$HOME/.local/state}/nvgui/nvim"
nvssh="${XDG_RUNTIME_DIR:-/tmp}/nvssh-$(id -u)"
find_nvgui() {
  if [ -n "$want" ]; then
    # Kullanıcı yolu açıkça verdiyse başkasına düşme.
    [ -x "$want" ] && printf '%s' "$want"
    return
  fi
  for c in "$(command -v nvgui 2>/dev/null)" "$HOME/opt/nvgui/bin/nvgui"; do
    if [ -n "$c" ] && [ -x "$c" ]; then printf '%s' "$c"; return; fi
  done
}
# Numara başka bir sürece geçmiş olabilir; komut satırında soketin yolu aranır.
alive() {
  [ -S "$1.sock" ] && [ -O "$1.sock" ] || return 1
  p=$(cat "$1.pid" 2>/dev/null)
  case "$p" in ''|*[!0-9]*) return 1;; esac
  if [ -r "/proc/$p/cmdline" ]; then tr '\0' ' ' <"/proc/$p/cmdline"
  else ps -o args= -p "$p" 2>/dev/null; fi | grep -qF -- "$1.sock"
}
"#;

/// Oturumu waypipe ortamının dışında başlatır. `mode`: auto, full, plain.
/// Akış çalışırsa `nvgui-relay` satırından sonrası ikilidir ve betik onunla biter. Yoksa
/// son satırı `nvgui=<yol>` ya da `nvim=<soket>` olur; düz yola düşüldüyse `why=` nedeni söyler.
const PREPARE: &str = r#"
echo nvgui-ok
found=
why=
if [ "$mode" != plain ]; then
  found=$(find_nvgui)
  if [ -z "$found" ]; then
    [ "$mode" = full ] && exit 4
    why=nvgui
  fi
fi
if [ -n "$dir" ]; then cd -- "$dir" || exit 6; fi
if [ -n "$found" ]; then
  if "$found" --help </dev/null 2>/dev/null | grep -q -e '--relay '; then
    # Oturum başlarken pencere de açılsın.
    echo nvgui-window
    "$found" --session "$name" --font "$font" --font-size "$size" --relay "$relay" $audio
    rc=$?
    case $rc in
      0|20) exit $rc;;
      9) ;;
      *) why=start;;
    esac
  fi
  # Farklı sürüm: pencere sunucuda çalışıp waypipe ile taşınır.
  if [ -z "$why" ]; then
    if [ "$waypipe" != 1 ]; then why=old
    elif ! command -v waypipe >/dev/null 2>&1; then why=waypipe
    fi
  fi
  if [ -n "$why" ] && [ "$mode" = full ]; then
    case $why in start) exit 5;; old) exit 12;; *) exit 3;; esac
  fi
fi
if [ "$mode" != plain ] && [ -z "$why" ]; then
  if "$found" --session "$name" --font "$font" --font-size "$size" --start </dev/null >&2; then
    printf 'nvgui=%s\n' "$found"
    exit 0
  fi
  [ "$mode" = full ] && exit 5
  why=start
fi
printf 'why=%s\n' "$why"
command -v nvim >/dev/null 2>&1 || exit 7
# nvssh ile açılmış aynı adlı oturum varsa ona bağlan.
if ! alive "$plain/$name" && alive "$nvssh/$name"; then
  printf 'nvim=%s\n' "$nvssh/$name.sock"
  exit 0
fi
base="$plain/$name"
if ! alive "$base"; then
  (umask 077; mkdir -p "$plain" && : >"$base.log") || exit 8
  rm -f "$base.sock" "$base.pid"
  # Bağlantı kapanınca SIGHUP almasın.
  if command -v setsid >/dev/null 2>&1; then run=setsid; else run=nohup; fi
  $run nvim --headless --listen "$base.sock" </dev/null >"$base.log" 2>&1 &
  p=$!
  printf '%s\n' "$p" >"$base.pid"
  n=0
  while [ ! -S "$base.sock" ]; do
    n=$((n + 1))
    if ! kill -0 "$p" 2>/dev/null || [ "$n" -gt 300 ]; then
      kill "$p" 2>/dev/null
      cat "$base.log" >&2
      exit 8
    fi
    sleep 0.05
  done
fi
printf 'nvim=%s\n' "$base.sock"
"#;

const LIST: &str = r#"
found=$(find_nvgui)
if [ -n "$found" ]; then "$found" --list-sessions </dev/null | sed 's/$/\ttam/'; fi
for d in "$plain" "$nvssh"; do
  for s in "$d"/*.sock; do
    b=${s%.sock}
    if alive "$b"; then printf '%s\tdüz\n' "${b##*/}"; fi
  done
done
"#;

/// Paketi standart girdiden (`tar.gz`) `~/opt/nvgui` altına kurar; önce ayrı yerde dener.
/// Oradaki başka dosyalara dokunmaz.
const INSTALL: &str = r#"
[ "$(uname -s) $(uname -m)" = "Linux $arch" ] || { uname -sm >&2; exit 10; }
dest="$HOME/opt/nvgui"
if [ -e "$dest" ] && [ ! -x "$dest/bin/nvgui" ]; then exit 11; fi
set -e
mkdir -p "$dest"
tmp=$(mktemp -d "$HOME/opt/.nvgui.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/new" "$tmp/old"
tar -xzf - -C "$tmp/new"
"$tmp/new/bin/nvgui" --help >/dev/null || exit 12
for d in bin lib share; do
  if [ -e "$dest/$d" ]; then mv "$dest/$d" "$tmp/old/"; fi
  if [ -e "$tmp/new/$d" ]; then mv "$tmp/new/$d" "$dest/$d"; fi
done
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// `kullanıcı@sunucu` ya da ssh config takma adı.
    pub host: String,
    pub port: Option<u16>,
    /// Verilmediyse `None`.
    pub session: Option<String>,
}

/// Parçalar ssh komut satırına girdiği için dar bir karakter kümesi kabul edilir.
pub fn parse_target(url: &str) -> Result<Target> {
    let usage = "beklenen biçim: [kullanıcı@]sunucu[:port][/oturum]";
    let rest = url.strip_prefix("ssh://").unwrap_or(url);
    let (authority, session) = match rest.split_once('/') {
        Some((authority, session)) => (authority, Some(session)),
        None => (rest, None),
    };
    if let Some(session) = session {
        validate_session_name(session)?;
    }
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
        session: session.map(str::to_owned),
    })
}

/// Soket yolu 108 baytla sınırlı olduğundan ad yerine özeti kullanılır.
fn host_hash(target: &Target) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (&target.host, target.port).hash(&mut h);
    h.finish()
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Tam yol olmuyorsa düz yol.
    Auto,
    Full,
    Plain,
}

enum Opened {
    /// Pencere kapandı ya da oturum bitti; başarılı mı?
    Finished(bool),
    /// Açık pencerenin bağlantısı koptu.
    Lost,
    /// Paylaşılan bağlantı yanıt vermedi; mux'suz ya da bekleyerek yeniden denenir.
    Retry,
    /// Sunucudaki nvgui'nin yolu; pencere waypipe ile taşınacak.
    Waypipe(String),
    /// Sunucudaki nvim soketi ve tam yolun neden kullanılmadığı (`why`).
    Plain { socket: String, why: String },
    /// Sunucuya ulaşılamadı; yeniden denenebilir.
    Unreachable,
}

struct Ssh {
    target: Target,
    session: String,
    /// Aynı sunucuya açılan pencereler paylaşır; pencere kapanınca bir süre daha yaşar ki
    /// sonraki açılış yeniden el sıkışmasın.
    control: PathBuf,
    window: PathBuf,
}

impl Ssh {
    fn new(target: &Target) -> Result<Self> {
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
            control: dir.join(format!("{:016x}.sock", host_hash(target))),
            window: dir.join(format!("{}.win", std::process::id())),
            session: target
                .session
                .clone()
                .unwrap_or_else(|| DEFAULT_SESSION.to_owned()),
            target: target.clone(),
        })
    }

    /// Parola bir kez sorulsun diye hazırlık ve pencere aynı bağlantıyı paylaşır.
    fn options(&self) -> Vec<String> {
        self.options_for(true)
    }

    fn options_for(&self, mux: bool) -> Vec<String> {
        let mut out = Vec::new();
        let mut push = |opt: String| {
            out.push("-o".to_owned());
            out.push(opt);
        };
        if mux {
            push("ControlMaster=auto".to_owned());
            push(format!("ControlPath={}", self.control.display()));
            push("ControlPersist=600".to_owned());
        } else {
            push("ControlMaster=no".to_owned());
            push("ControlPath=none".to_owned());
        }
        for opt in [
            "ServerAliveInterval=5",
            "ServerAliveCountMax=2",
            "ConnectTimeout=10",
        ] {
            push(opt.to_owned());
        }
        if let Some(port) = self.target.port {
            out.push("-p".to_owned());
            out.push(port.to_string());
        }
        out
    }

    /// Betiği sunucuda `sh` ile çalıştırır; stderr kullanıcıya akar.
    fn script(&self, script: &str) -> Result<std::process::Output> {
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
        Ok(child.wait_with_output()?)
    }

    /// Oturumu hazırlar ve tam yolda pencereyi kapanana dek sürer.
    fn open(
        &self,
        args: &ConnectArgs,
        mode: Mode,
        bridge: &mut Bridge,
        mux: bool,
    ) -> Result<Opened> {
        let mut script = String::new();
        for (key, value) in [
            ("want", args.remote_nvgui.as_deref().unwrap_or_default()),
            ("name", &self.session),
            ("dir", args.dir.as_deref().unwrap_or_default()),
            ("font", &args.font_family),
            ("size", &args.font_size.to_string()),
            ("relay", &relay::version()),
            ("audio", if args.audio { "--audio" } else { "" }),
            ("waypipe", if has_waypipe() { "1" } else { "0" }),
            (
                "mode",
                match mode {
                    Mode::Auto => "auto",
                    Mode::Full => "full",
                    Mode::Plain => "plain",
                },
            ),
        ] {
            script.push_str(&format!("{key}={}\n", sh_quote(value)));
        }
        script.push_str(COMMON);
        script.push_str(PREPARE);
        let mut command = Command::new("ssh");
        command
            .args(self.options_for(mux))
            .arg(&self.target.host)
            // Standart girdi akışa kalır.
            .args(["sh", "-c", &sh_quote(&script)]);
        // Uykudan dönen bilgisayarda paylaşılan bağlantı ölü olabilir.
        let shared = (mux && self.is_alive()).then_some(SILENCE);
        let (lines, status) = match bridge.connect(&mut command, shared)? {
            Outcome::Finished(ok) => return Ok(Opened::Finished(ok)),
            // Paylaşılan bağlantıyı kapatma; başka pencereler kullanıyor olabilir.
            Outcome::Silent => return Ok(Opened::Retry),
            Outcome::Lost(status) if status.code() == Some(SSH_LOST) => return Ok(Opened::Lost),
            Outcome::Lost(_) => bail!("oturum bağlantısı koptu"),
            Outcome::Script(lines, status) => (lines, status),
        };
        let host = &self.target.host;
        match status.code() {
            Some(0) => {}
            Some(SSH_LOST) => return Ok(Opened::Unreachable),
            Some(3) => bail!("{host} üzerinde waypipe yok (Fedora: sudo dnf install waypipe)"),
            Some(4) => bail!(
                "{host} üzerinde nvgui bulunamadı; --install ile kurun \
                 ya da yolunu --remote-nvgui ile verin"
            ),
            Some(5) => bail!("{host} üzerindeki oturum başlatılamadı (neden yukarıda)"),
            Some(6) => bail!("{host} üzerinde --dir ile verilen dizine girilemedi"),
            Some(7) => bail!("{host} üzerinde nvim bulunamadı"),
            Some(8) => bail!("{host} üzerinde nvim başlatılamadı (neden yukarıda)"),
            Some(12) => bail!("{host} üzerindeki nvgui'nin sürümü farklı; --install ile yenileyin"),
            _ => bail!("{host} hazırlanamadı: {status}"),
        }
        let field = |key: &str| {
            lines
                .iter()
                .rev()
                .find_map(|l| l.strip_prefix(key).map(str::to_owned))
        };
        if let Some(nvgui) = field("nvgui=") {
            return Ok(Opened::Waypipe(nvgui));
        }
        let socket = field("nvim=").context("sunucudan beklenmeyen yanıt")?;
        Ok(Opened::Plain {
            socket,
            why: field("why=").unwrap_or_default(),
        })
    }

    /// Bu sunucuda son açılış tam yolla olduysa pencere bağlantıyı beklemeden açılır.
    fn hint_path(&self) -> Option<PathBuf> {
        let state = match std::env::var_os("XDG_STATE_HOME") {
            Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir),
            _ => PathBuf::from(std::env::var_os("HOME")?).join(".local/state"),
        };
        let name = format!("{:016x}", host_hash(&self.target));
        Some(state.join("nvgui/hosts").join(name))
    }

    fn remember(&self, full: bool) {
        let Some(path) = self.hint_path() else {
            return;
        };
        // Yalnızca hız ipucu; yazılamazsa pencere biraz geç açılır.
        if full {
            let _ = path.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(path, "");
        } else {
            let _ = std::fs::remove_file(path);
        }
    }

    fn list(&self) -> Result<()> {
        let out = self.script(&format!("want=\n{COMMON}{LIST}"))?;
        let host = &self.target.host;
        if out.status.code() == Some(SSH_LOST) {
            bail!("{host} sunucusuna bağlanılamadı");
        }
        let text = String::from_utf8_lossy(&out.stdout);
        for (name, kind) in text.lines().filter_map(|l| l.split_once('\t')) {
            println!("{name}\t{kind}");
        }
        Ok(())
    }

    /// Çalışan paketi (`bin`, `lib`, `share`) sunucudaki `~/opt/nvgui` altına kopyalar.
    fn install(&self) -> Result<()> {
        let host = &self.target.host;
        let prefix = package_root()?;
        let dirs = ["bin", "lib", "share"]
            .into_iter()
            .filter(|d| prefix.join(d).is_dir());
        eprintln!("nvgui: {host}:~/opt/nvgui altına kuruluyor…");
        let mut tar = Command::new("tar")
            .arg("-C")
            .arg(&prefix)
            .args(["-czf", "-"])
            .args(dirs)
            .stdout(Stdio::piped())
            .spawn()
            .context("tar çalıştırılamadı")?;
        let stdin = tar.stdout.take().context("tar çıktısı alınamadı")?;
        let script = format!("arch={}\n{INSTALL}", std::env::consts::ARCH);
        let status = Command::new("ssh")
            .args(self.options())
            .arg(&self.target.host)
            .args(["sh", "-c", &sh_quote(&script)])
            .stdin(stdin)
            .status()
            .context("ssh çalıştırılamadı")?;
        let packed = tar.wait()?;
        match status.code() {
            Some(0) if packed.success() => {
                eprintln!("nvgui: kuruldu");
                Ok(())
            }
            Some(0) => bail!("paket eksik gönderildi: tar {packed}"),
            Some(SSH_LOST) => bail!("{host} sunucusuna bağlanılamadı"),
            Some(10) => bail!("{host} bu paketle uyumlu değil (Linux x86_64 gerekir)"),
            Some(11) => bail!("{host}:~/opt/nvgui var ama nvgui kurulumu değil; dokunulmadı"),
            Some(12) => bail!("nvgui {host} üzerinde çalışmıyor (neden yukarıda); kurulmadı"),
            _ => bail!("{host} üzerine kurulamadı: {status}"),
        }
    }

    /// Uzak nvim soketini buraya taşır ve pencereyi yerel nvgui ile açar.
    fn present_plain(&self, socket: &str, args: &ConnectArgs, clipboard: bool) -> Result<()> {
        let local = self.window.with_extension("nvim");
        let _ = std::fs::remove_file(&local);
        let status = Command::new("ssh")
            .args(self.options())
            .args(["-O", "forward", "-L"])
            .arg(format!("{}:{socket}", local.display()))
            .arg(&self.target.host)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()
            .context("ssh çalıştırılamadı")?;
        if !status.success() {
            // Bağlantı tam bu sırada koptuysa döngü yeniden dener.
            if self.is_alive() {
                bail!("nvim soketi {} üzerinden taşınamadı", self.target.host);
            }
            return Ok(());
        }
        let cancel_local = local.clone();
        let _forward = ForwardGuard::new(local.clone(), move || {
            self.cancel_forward(&cancel_local, socket);
        });
        let status = Command::new(std::env::current_exe().context("program yolu bulunamadı")?)
            .args(clipboard.then_some("--clipboard"))
            .args(["--ui-only", "--font", &args.font_family])
            .args(["--font-size", &args.font_size.to_string()])
            .arg("--server")
            .arg(&local)
            .status()
            .context("nvgui penceresi açılamadı")?;
        drop(_forward);
        // ssh soketleri kapattıktan hemen sonra çıkar; canlılık denetimi onu beklesin.
        std::thread::sleep(Duration::from_millis(200));
        if !status.success() && self.is_alive() {
            bail!("nvgui penceresi hatayla kapandı: {status}");
        }
        Ok(())
    }

    /// Pencere kapanana ya da bağlantı kopana kadar sürer.
    fn present(&self, nvgui: &str, clipboard: bool) -> Result<Option<i32>> {
        let status = Command::new("waypipe")
            .args(["--no-gpu", "ssh"])
            .args(self.options())
            .arg(&self.target.host)
            .arg(sh_quote(nvgui))
            .args(["--session", &self.session])
            .args(clipboard.then_some("--clipboard"))
            .status()
            .context("waypipe çalıştırılamadı")?;
        Ok(status.code())
    }

    fn cancel_forward(&self, local: &Path, socket: &str) {
        // Paylaşılan bağlantı yaşamayı sürdürür; bu pencerenin yönlendirmesi kalmasın.
        let _ = Command::new("ssh")
            .args(["-O", "cancel", "-o"])
            .arg(format!("ControlPath={}", self.control.display()))
            .arg("-L")
            .arg(format!("{}:{socket}", local.display()))
            .arg(&self.target.host)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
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
        let _ = std::fs::remove_file(&self.window);
    }
}

/// Yönlendirilen yerel soketi hata ve erken dönüşte de iptal edip siler.
struct ForwardGuard<F: FnOnce()> {
    local: PathBuf,
    cancel: Option<F>,
}

impl<F: FnOnce()> ForwardGuard<F> {
    fn new(local: PathBuf, cancel: F) -> Self {
        Self {
            local,
            cancel: Some(cancel),
        }
    }
}

impl<F: FnOnce()> Drop for ForwardGuard<F> {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel();
        }
        let _ = std::fs::remove_file(&self.local);
    }
}

/// Zip'ten açılmış paketin kökü.
fn package_root() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("program yolu bulunamadı")?;
    exe.parent()
        .and_then(Path::parent)
        .filter(|root| {
            root.join("bin/nvgui-present").is_file()
                && root.join("share/nvgui/lua/nvgui/init.lua").is_file()
        })
        .map(Path::to_owned)
        .context("--install yalnızca zip paketinden çalışan nvgui ile kullanılabilir")
}

/// Düz yola neden düşüldüğünü ve tam yol için ne gerektiğini söyler.
fn explain_plain(host: &str, why: &str) {
    let mut fixes = Vec::new();
    for item in why.split_whitespace() {
        fixes.push(match item {
            "nvgui" => "sunucuda nvgui yok (kurmak için --install ekleyin)",
            "waypipe" => "sunucuda waypipe yok (Fedora: sudo dnf install waypipe)",
            "old" => {
                "sunucudaki nvgui'nin sürümü farklı (--install ile yenileyin ya da bu \
                 bilgisayara waypipe kurun)"
            }
            "start" => "sunucudaki nvgui oturum açamadı (neden yukarıda)",
            _ => continue,
        });
    }
    eprintln!("nvgui: {host}: düz Neovim penceresi açılıyor; gömülü uygulama, resim ve PDF yok");
    for fix in fixes {
        eprintln!("  - {fix}");
    }
}

fn has_waypipe() -> bool {
    Command::new("waypipe")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

// İzni sunucudan sormak, uzak tarafın kendi kendine izin vermesi olur.
// Yalnızca --connect sırasında yerel init.lua değerlendirilir.
fn local_clipboard_setting() -> bool {
    let Some(root) = crate::cli::find_lua_dir() else {
        return false;
    };
    Command::new("timeout").args(["-k","1","3","nvim","--headless","-n","-i","NONE","--cmd",
        "lua vim.opt.runtimepath:prepend(vim.env.NVGUI_LUA_DIR)",
        "+lua if require('nvgui').get_config().clipboard.remote then io.stdout:write('nvgui-clipboard') end",
        "+qa!"]).env("NVGUI_LUA_DIR",root).stdin(Stdio::null()).output()
        .is_ok_and(|o|o.status.success() && o.stdout==b"nvgui-clipboard")
}

struct RetryState {
    use_mux: bool,
    delay: Duration,
}

impl RetryState {
    fn new() -> Self {
        Self {
            use_mux: true,
            delay: Duration::from_secs(1),
        }
    }

    fn on_retry(&mut self) -> Option<Duration> {
        if self.use_mux {
            self.use_mux = false;
            None
        } else {
            let wait = self.delay;
            self.delay = (self.delay * 2).min(MAX_RETRY_DELAY);
            Some(wait)
        }
    }

    fn reset_delay(&mut self) {
        self.delay = Duration::from_secs(1);
    }
}

pub fn run(args: &ConnectArgs) -> Result<ExitCode> {
    let ssh = Ssh::new(&args.target)?;
    let host = &args.target.host;
    if args.list {
        ssh.list()?;
        return Ok(ExitCode::SUCCESS);
    }
    if args.install {
        ssh.install()?;
    }
    let clipboard = args.clipboard || local_clipboard_setting();
    let mut mode = if args.ui_only {
        Mode::Plain
    } else if args.remote_nvgui.is_some() {
        Mode::Full
    } else {
        Mode::Auto
    };
    let mut bridge = Bridge::new(ssh.window.clone(), clipboard)?;
    bridge.audio_allowed = args.audio;
    if mode != Mode::Plain && ssh.hint_path().is_some_and(|p| p.exists()) {
        bridge.open_window()?;
    }
    let mut connected_before = false;
    let mut retry = RetryState::new();
    loop {
        let opened = ssh.open(args, mode, &mut bridge, retry.use_mux)?;
        if matches!(opened, Opened::Waypipe(_) | Opened::Plain { .. }) {
            bridge.close_window();
            ssh.remember(false);
            if connected_before {
                eprintln!("nvgui: {host} ile yeniden bağlanıldı");
            }
            retry.reset_delay();
        }
        match opened {
            Opened::Finished(ok) => {
                ssh.remember(true);
                return Ok(if ok {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                });
            }
            Opened::Retry => {
                if let Some(wait) = retry.on_retry()
                    && !bridge.idle(wait)
                {
                    return Ok(ExitCode::SUCCESS);
                }
                continue;
            }
            Opened::Lost => {
                mode = Mode::Full;
                retry.reset_delay();
            }
            Opened::Waypipe(nvgui) => {
                // Yeniden bağlanınca başka türden bir oturuma geçilmesin.
                mode = Mode::Full;
                let code = ssh.present(&nvgui, clipboard)?;
                // Bağlantı ayaktaysa pencere kapatılmış ya da oturum bitmiştir.
                if code == Some(0) || ssh.is_alive() {
                    let ok = code == Some(0);
                    return Ok(if ok {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    });
                }
            }
            Opened::Plain { socket, why } => {
                if !connected_before && !args.ui_only {
                    explain_plain(host, &why);
                }
                mode = Mode::Plain;
                ssh.present_plain(&socket, args, clipboard)?;
                if ssh.is_alive() {
                    return Ok(ExitCode::SUCCESS);
                }
            }
            Opened::Unreachable if !connected_before => bail!("{host} sunucusuna bağlanılamadı"),
            Opened::Unreachable => {
                if !bridge.idle(retry.delay) {
                    return Ok(ExitCode::SUCCESS);
                }
                retry.delay = (retry.delay * 2).min(MAX_RETRY_DELAY);
                continue;
            }
        }
        connected_before = true;
        bridge.on_reconnect = Some(format!("nvgui: {host} ile yeniden bağlanıldı"));
        bridge.set_status("bağlantı koptu, yeniden bağlanılıyor…");
        eprintln!("nvgui: {host} bağlantısı koptu, yeniden bağlanılıyor (Ctrl+C bırakır)");
        if !bridge.idle(retry.delay) {
            return Ok(ExitCode::SUCCESS);
        }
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
            session: (!session.is_empty()).then(|| session.into()),
        };
        for (url, want) in [
            ("ssh://sunucu/dev", t("sunucu", None, "dev")),
            ("sunucu/dev", t("sunucu", None, "dev")),
            ("sunucu", t("sunucu", None, "")),
            ("ssh://ali@sunucu:22", t("ali@sunucu", Some(22), "")),
            (
                "ssh://ali@10.0.0.2:2222/is-1",
                t("ali@10.0.0.2", Some(2222), "is-1"),
            ),
            ("ssh://[fe80::1]:22/a", t("fe80::1", Some(22), "a")),
        ] {
            assert_eq!(parse_target(url).unwrap(), want);
        }
        for bad in [
            "",
            "-oProxyCommand=x",
            "http://sunucu",
            "sunucu/a/b",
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

    #[test]
    fn ssh_options_disable_control_path_when_mux_off() {
        let ssh = Ssh {
            target: Target {
                host: "ali@sunucu".into(),
                port: Some(2222),
                session: Some("dev".into()),
            },
            session: "dev".into(),
            control: PathBuf::from("/tmp/nvgui-test.sock"),
            window: PathBuf::from("/tmp/nvgui-test.win"),
        };
        let mux_on = ssh.options_for(true);
        assert_eq!(ssh.options(), mux_on);
        assert_eq!(
            mux_on.iter().map(String::as_str).collect::<Vec<_>>(),
            [
                "-o",
                "ControlMaster=auto",
                "-o",
                "ControlPath=/tmp/nvgui-test.sock",
                "-o",
                "ControlPersist=600",
                "-o",
                "ServerAliveInterval=5",
                "-o",
                "ServerAliveCountMax=2",
                "-o",
                "ConnectTimeout=10",
                "-p",
                "2222",
            ]
        );
        let mux_off = ssh.options_for(false);
        assert_eq!(
            mux_off.iter().map(String::as_str).collect::<Vec<_>>(),
            [
                "-o",
                "ControlMaster=no",
                "-o",
                "ControlPath=none",
                "-o",
                "ServerAliveInterval=5",
                "-o",
                "ServerAliveCountMax=2",
                "-o",
                "ConnectTimeout=10",
                "-p",
                "2222",
            ]
        );
        assert!(!mux_off.iter().any(|o| o.starts_with("ControlPersist")));
    }

    #[test]
    fn retry_state_falls_back_to_no_mux_then_backs_off() {
        let mut retry = RetryState::new();
        assert!(retry.use_mux);
        assert_eq!(retry.on_retry(), None);
        assert!(!retry.use_mux);
        assert_eq!(retry.on_retry(), Some(Duration::from_secs(1)));
        assert_eq!(retry.on_retry(), Some(Duration::from_secs(2)));
        assert_eq!(retry.on_retry(), Some(Duration::from_secs(4)));
        assert_eq!(retry.on_retry(), Some(Duration::from_secs(8)));
        assert_eq!(retry.on_retry(), Some(MAX_RETRY_DELAY));
        assert_eq!(retry.on_retry(), Some(MAX_RETRY_DELAY));
        retry.reset_delay();
        assert!(!retry.use_mux);
        assert_eq!(retry.on_retry(), Some(Duration::from_secs(1)));
    }

    #[test]
    fn forward_guard_cancels_and_removes_socket_on_early_error() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nvgui-forward-guard-{}-{nonce}.nvim",
            std::process::id()
        ));
        std::fs::write(&path, b"").unwrap();
        let canceled = std::cell::Cell::new(false);
        let fail = || -> Result<()> { bail!("erken hata") };
        let run = || -> Result<()> {
            let _guard = ForwardGuard::new(path.clone(), || canceled.set(true));
            assert!(path.exists());
            fail()?;
            Ok(())
        };
        assert!(run().is_err());
        assert!(canceled.get());
        assert!(!path.exists());
    }
}
