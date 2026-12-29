//! Elle CLI argüman ayrıştırıcı ve `lua_dir` bulucu.

use std::path::{Path, PathBuf};

use nvgui_session::Endpoint;

use crate::connect::{Target, parse_target};

pub const USAGE: &str = "\
Kullanım: nvgui [SEÇENEKLER] [dosyalar...]

Seçenekler:
  --server <soket>    Var olan Neovim --listen soketine bağlan
  --nvim <prog>       Neovim çalıştırılabilir dosyası (varsayılan: nvim)
  --font <aile>       Font ailesi (varsayılan: monospace)
  --font-size <pt>    Mantıksal font boyutu (varsayılan: 14)
  --clipboard         Uzak bağlantıda masaüstü panosunu paylaş
  --fullscreen        Pencereyi tam ekran aç
  --clean             Gömülü Neovim'i --clean ile başlat
  --session <ad>      Kalıcı oturum: pencere kapansa da uygulamalar yaşar.
                      Oturum yoksa başlatılır, varsa ona bağlanılır.
  --tty               --session ile: oturumu bu terminalde aç (nvim --remote-ui)
  --headless          --session ile: oturum sunucusunu ön planda çalıştır
  --relay <sürüm>     --session ile: uzak pencere akışı (--connect kullanır)
  --start             --session ile: oturumu arka planda başlat, pencere açma
  --connect <sunucu> [oturum]
                      Uzak oturum: [kullanıcı@]sunucu[:port][/oturum] ya da ssh
                      takma adı; oturum verilmezse 0. Sunucuda yalnızca nvim varsa
                      düz Neovim penceresi açılır.
  --install           --connect ile: bu nvgui'yi sunucuya (~/opt/nvgui) kur, sonra bağlan
  --audio             --connect ile: sunucudaki uygulamaların sesini bu bilgisayarda çal
  --dir <dizin>       --connect ile: yeni oturumun sunucudaki başlangıç dizini
  --remote-nvgui <y>  --connect ile: sunucudaki nvgui'nin yolu
  --ui-only           --connect ya da --server ile: yalnızca Neovim arayüzü,
                      gömülü uygulama ve eklenti yok
  --list-sessions     Çalışan oturumları listele (--connect ile: sunucudakileri)
  --version, -V       Sürümü göster
  --help, -h          Bu yardım metnini göster
";

/// Paketle aynı numara: `0.1.0-59`. Yapı numarasını `scripts/dist` verir.
pub fn version() -> String {
    let build = option_env!("NVGUI_BUILD").unwrap_or("dev");
    format!("nvgui {}-{build}", env!("CARGO_PKG_VERSION"))
}

#[derive(Debug, Clone)]
pub struct CliArgs {
    pub clipboard: bool,
    pub endpoint: Endpoint,
    pub font_family: String,
    pub font_size: f32,
    pub lua_dir: Option<PathBuf>,
    pub ui_only: bool,
    pub fullscreen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionMode {
    Window,
    Tty,
    Headless,
    Start,
    List,
    /// Uzak pencerenin sunucu ucu; değer istemcinin akış sürümü.
    Relay {
        version: String,
        audio: bool,
    },
}

#[derive(Debug, Clone)]
pub struct SessionArgs {
    pub clipboard: bool,
    pub mode: SessionMode,
    pub name: String,
    pub font_family: String,
    pub font_size: f32,
    pub nvim_prog: String,
    pub clean: bool,
    pub files: Vec<String>,
    pub lua_dir: Option<PathBuf>,
    pub fullscreen: bool,
}

#[derive(Debug, Clone)]
pub struct ConnectArgs {
    pub clipboard: bool,
    pub target: Target,
    pub remote_nvgui: Option<String>,
    pub dir: Option<String>,
    pub install: bool,
    pub ui_only: bool,
    pub list: bool,
    pub audio: bool,
    pub font_family: String,
    pub font_size: f32,
}

#[derive(Debug)]
pub enum ParseOutcome {
    Connect(ConnectArgs),
    Run(CliArgs),
    Session(SessionArgs),
    Help,
    Version,
}

pub fn parse_args<I: IntoIterator<Item = String>>(iter: I) -> anyhow::Result<ParseOutcome> {
    let mut server: Option<PathBuf> = None;
    let mut nvim_prog = "nvim".to_owned();
    let mut font_family = "monospace".to_owned();
    let mut font_size: f32 = 14.0;
    let mut clean = false;
    let mut files = Vec::new();
    let mut positional_only = false;
    let mut session: Option<String> = None;
    let mut mode = SessionMode::Window;
    let mut connect: Option<Target> = None;
    let mut remote_nvgui: Option<String> = None;
    let mut dir: Option<String> = None;
    let mut install = false;
    let mut audio = false;
    let mut ui_only = false;
    let mut clipboard = false;
    let mut fullscreen = false;

    let mut args = iter.into_iter();
    while let Some(arg) = args.next() {
        if positional_only {
            files.push(arg);
            continue;
        }
        if arg == "--" {
            positional_only = true;
            continue;
        }
        if arg == "--help" || arg == "-h" {
            return Ok(ParseOutcome::Help);
        }
        if arg == "--version" || arg == "-V" {
            return Ok(ParseOutcome::Version);
        }
        if let Some(m) = match arg.as_str() {
            "--tty" => Some(SessionMode::Tty),
            "--headless" => Some(SessionMode::Headless),
            "--start" => Some(SessionMode::Start),
            "--list-sessions" => Some(SessionMode::List),
            _ => None,
        } {
            if mode != SessionMode::Window {
                anyhow::bail!(
                    "--tty, --headless, --start ve --list-sessions birlikte kullanılamaz"
                );
            }
            mode = m;
            continue;
        }
        if let Some(val) = take_value(&arg, "--relay", &mut args)? {
            mode = SessionMode::Relay {
                version: val,
                audio: false,
            };
            continue;
        }
        if let Some(val) = take_value(&arg, "--connect", &mut args)? {
            connect = Some(parse_target(&val)?);
            continue;
        }
        if let Some(val) = take_value(&arg, "--remote-nvgui", &mut args)? {
            remote_nvgui = Some(val);
            continue;
        }
        if let Some(val) = take_value(&arg, "--dir", &mut args)? {
            dir = Some(val);
            continue;
        }
        if arg == "--audio" {
            audio = true;
            continue;
        }
        if arg == "--install" {
            install = true;
            continue;
        }
        if arg == "--clipboard" {
            clipboard = true;
            continue;
        }
        if arg == "--fullscreen" {
            fullscreen = true;
            continue;
        }
        if arg == "--ui-only" {
            ui_only = true;
            continue;
        }
        if let Some(val) = take_value(&arg, "--session", &mut args)? {
            validate_session_name(&val)?;
            session = Some(val);
            continue;
        }
        if arg == "--clean" {
            clean = true;
            continue;
        }
        if let Some(val) = take_value(&arg, "--server", &mut args)? {
            if val.is_empty() {
                anyhow::bail!("--server boş olamaz");
            }
            server = Some(PathBuf::from(val));
            continue;
        }
        if let Some(val) = take_value(&arg, "--nvim", &mut args)? {
            if val.is_empty() {
                anyhow::bail!("--nvim boş olamaz");
            }
            nvim_prog = val;
            continue;
        }
        if let Some(val) = take_value(&arg, "--font", &mut args)? {
            if val.is_empty() {
                anyhow::bail!("--font boş olamaz");
            }
            font_family = val;
            continue;
        }
        if let Some(val) = take_value(&arg, "--font-size", &mut args)? {
            let parsed: f32 = val
                .parse()
                .map_err(|_| anyhow::anyhow!("geçersiz --font-size değeri: {val}"))?;
            if !parsed.is_finite() || parsed <= 0.0 {
                anyhow::bail!("--font-size pozitif ve sonlu olmalı: {val}");
            }
            font_size = parsed;
            continue;
        }
        if arg.starts_with('-') && arg != "-" {
            anyhow::bail!("bilinmeyen seçenek: {arg}\n{USAGE}");
        }
        files.push(arg);
    }

    if let Some(mut target) = connect {
        if fullscreen {
            anyhow::bail!(
                "--fullscreen --connect ile kullanılamaz; içeride :Nvgui fullscreen verin"
            );
        }
        let list = mode == SessionMode::List;
        if !(list || mode == SessionMode::Window) || server.is_some() || clean {
            anyhow::bail!(
                "--connect; --server, --clean, --tty, --headless ve --start ile kullanılamaz"
            );
        }
        if ui_only && audio {
            anyhow::bail!("--audio düz Neovim penceresinde kullanılamaz");
        }
        if ui_only && (install || remote_nvgui.is_some()) {
            anyhow::bail!(
                "--ui-only sunucudaki nvgui'yi kullanmaz; --install ve --remote-nvgui ile verilemez"
            );
        }
        if install && (list || remote_nvgui.is_some()) {
            anyhow::bail!("--install; --list-sessions ve --remote-nvgui ile kullanılamaz");
        }
        // Oturum adı adreste, ikinci sözcükte ya da --session ile verilebilir; yalnızca birinde.
        let mut names = target
            .session
            .take()
            .into_iter()
            .chain(session)
            .chain(files);
        let name = names.next();
        if names.next().is_some() {
            anyhow::bail!("--connect tek bir oturum adı alır");
        }
        if let Some(name) = &name {
            validate_session_name(name)?;
        }
        target.session = name;
        return Ok(ParseOutcome::Connect(ConnectArgs {
            clipboard,
            target,
            remote_nvgui,
            dir,
            install,
            ui_only,
            list,
            audio,
            font_family,
            font_size,
        }));
    }
    match &mut mode {
        SessionMode::Relay { audio: a, .. } => *a = audio,
        _ if audio => anyhow::bail!("--audio için --connect gerekli"),
        _ => {}
    }
    if remote_nvgui.is_some() || install || dir.is_some() {
        anyhow::bail!("--remote-nvgui, --install ve --dir için --connect gerekli");
    }
    if ui_only && server.is_none() {
        anyhow::bail!("--ui-only için --connect ya da --server gerekli");
    }

    if session.is_some() || mode != SessionMode::Window {
        if server.is_some() {
            anyhow::bail!("--server ile --session birlikte kullanılamaz");
        }
        let name = match session {
            Some(name) => name,
            None if mode == SessionMode::List => String::new(),
            None => anyhow::bail!("--tty, --headless ve --start için --session <ad> gerekli"),
        };
        return Ok(ParseOutcome::Session(SessionArgs {
            clipboard,
            mode,
            name,
            font_family,
            font_size,
            nvim_prog,
            clean,
            files,
            lua_dir: find_lua_dir(),
            fullscreen,
        }));
    }

    let endpoint = match server {
        Some(sock) => {
            if clean || !files.is_empty() {
                anyhow::bail!("--server ile --clean veya dosya argümanı birlikte kullanılamaz");
            }
            Endpoint::Socket(sock)
        }
        None => {
            let mut nvim_args = Vec::with_capacity(2 + files.len());
            nvim_args.push("--embed".to_owned());
            if clean {
                nvim_args.push("--clean".to_owned());
            }
            nvim_args.extend(files);
            Endpoint::Embed {
                program: nvim_prog,
                args: nvim_args,
            }
        }
    };

    Ok(ParseOutcome::Run(CliArgs {
        clipboard,
        endpoint,
        font_family,
        font_size,
        lua_dir: find_lua_dir(),
        ui_only,
        fullscreen,
    }))
}

/// Ad dosya yoluna ve uzak komut satırına girdiği için dar bir kümeyle sınırlıdır.
pub fn validate_session_name(name: &str) -> anyhow::Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 32
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !ok {
        anyhow::bail!("geçersiz oturum adı '{name}': en çok 32 harf, rakam, - ve _");
    }
    Ok(())
}

fn take_value(
    arg: &str,
    flag: &str,
    rest: &mut impl Iterator<Item = String>,
) -> anyhow::Result<Option<String>> {
    if arg == flag {
        let val = rest
            .next()
            .ok_or_else(|| anyhow::anyhow!("{flag} için değer bekleniyor"))?;
        return Ok(Some(val));
    }
    if let Some(val) = arg.strip_prefix(flag).and_then(|s| s.strip_prefix('=')) {
        return Ok(Some(val.to_owned()));
    }
    Ok(None)
}

/// Önce `NVGUI_LUA_DIR`, sonra binary'ye göre `../share/nvgui`, en son çalışma alanı kökü.
pub fn find_lua_dir() -> Option<PathBuf> {
    if let Some(env_dir) = std::env::var_os("NVGUI_LUA_DIR")
        && !env_dir.is_empty()
    {
        let p = PathBuf::from(env_dir);
        if !has_nvgui_lua(&p) {
            tracing::warn!(path = %p.display(), "NVGUI_LUA_DIR içinde lua/nvgui/init.lua bulunamadı");
        }
        return Some(p);
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(bin_dir) = exe.parent()
    {
        if let Some(prefix) = bin_dir.parent() {
            let installed = prefix.join("share").join("nvgui");
            if has_nvgui_lua(&installed) {
                return Some(installed);
            }
        }
        for ancestor in bin_dir.ancestors() {
            if has_nvgui_lua(ancestor) {
                return Some(ancestor.to_path_buf());
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            if has_nvgui_lua(ancestor) {
                return Some(ancestor.to_path_buf());
            }
        }
    }

    None
}

fn has_nvgui_lua(dir: &Path) -> bool {
    dir.join("lua").join("nvgui").join("init.lua").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> anyhow::Result<ParseOutcome> {
        parse_args(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn version_flag_but_not_after_double_dash() {
        for line in ["--version", "-V", "--clean --version"] {
            assert!(matches!(parse(line), Ok(ParseOutcome::Version)), "{line}");
        }
        assert!(matches!(parse("-- --version"), Ok(ParseOutcome::Run(_))));
        assert!(version().starts_with("nvgui 0."));
    }

    #[test]
    fn connect_takes_one_session_name() {
        for (line, want) in [
            ("--connect sunucu", None),
            ("--connect sunucu api", Some("api")),
            ("--connect sunucu/api --install", Some("api")),
            ("--connect sunucu --session api --ui-only", Some("api")),
        ] {
            let Ok(ParseOutcome::Connect(args)) = parse(line) else {
                panic!("{line}");
            };
            assert_eq!(args.target.session.as_deref(), want, "{line}");
        }
        for bad in [
            "--connect sunucu a b",
            "--connect sunucu/a b",
            "--connect sunucu $(id)",
            "--connect sunucu --tty",
            "--connect sunucu --ui-only --install",
            "--install",
            "--ui-only",
            "--dir x",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
