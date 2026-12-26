//! Elle CLI argüman ayrıştırıcı ve `lua_dir` bulucu.

use std::path::{Path, PathBuf};

use nvgui_session::Endpoint;

pub const USAGE: &str = "\
Kullanım: nvgui [SEÇENEKLER] [dosyalar...]

Seçenekler:
  --server <soket>    Var olan Neovim --listen soketine bağlan
  --nvim <prog>       Neovim çalıştırılabilir dosyası (varsayılan: nvim)
  --font <aile>       Font ailesi (varsayılan: monospace)
  --font-size <pt>    Mantıksal font boyutu (varsayılan: 14)
  --clean             Gömülü Neovim'i --clean ile başlat
  --help, -h          Bu yardım metnini göster
";

#[derive(Debug, Clone)]
pub struct CliArgs {
    pub endpoint: Endpoint,
    pub font_family: String,
    pub font_size: f32,
    pub lua_dir: Option<PathBuf>,
}

pub enum ParseOutcome {
    Run(CliArgs),
    Help,
}

pub fn parse_args<I: IntoIterator<Item = String>>(iter: I) -> anyhow::Result<ParseOutcome> {
    let mut server: Option<PathBuf> = None;
    let mut nvim_prog = "nvim".to_owned();
    let mut font_family = "monospace".to_owned();
    let mut font_size: f32 = 14.0;
    let mut clean = false;
    let mut files = Vec::new();
    let mut positional_only = false;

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
        endpoint,
        font_family,
        font_size,
        lua_dir: find_lua_dir(),
    }))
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
