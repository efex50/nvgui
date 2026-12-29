//! Kalıcı tanı: panik ve hatalı çıkış nedeni `stdpath("state")/nvgui/crash/` altına kısa rapor
//! olarak yazılır. Rapora buffer metni girmez.

use std::backtrace::Backtrace;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_REPORTS: usize = 10;
const MAX_MESSAGE: usize = 200;

/// Neovim'in `stdpath("state")` kuralı.
fn report_dir() -> Option<PathBuf> {
    let state = match std::env::var_os("XDG_STATE_HOME") {
        Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir),
        _ => PathBuf::from(std::env::var_os("HOME")?).join(".local/state"),
    };
    let app = std::env::var_os("NVIM_APPNAME").filter(|a| !a.is_empty());
    Some(
        state
            .join(app.unwrap_or_else(|| "nvim".into()))
            .join("nvgui/crash"),
    )
}

/// Panik iletileri dilimlenen metni `` `…` `` ya da tırnak içinde alıntılayabilir; o kısım atılır.
fn redact(message: &str) -> String {
    let cut = message
        .find(['`', '"', '\'', '\n'])
        .unwrap_or(message.len());
    message[..cut].chars().take(MAX_MESSAGE).collect()
}

fn write_in(dir: &Path, now: Duration, kind: &str, detail: &str) -> std::io::Result<PathBuf> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    // Sabit genişlik: ad sırası zaman sırasıdır.
    let path = dir.join(format!(
        "{:012}-{:09}-{}-{kind}.txt",
        now.as_secs(),
        now.subsec_nanos(),
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    writeln!(
        file,
        "nvgui {} ({kind})\nzaman (unix): {}\n{detail}",
        env!("CARGO_PKG_VERSION"),
        now.as_secs()
    )?;
    let mut names: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    names.sort();
    for old in &names[..names.len().saturating_sub(MAX_REPORTS)] {
        let _ = fs::remove_file(old);
    }
    Ok(path)
}

/// Rapor yazar ve yolunu stderr'e bildirir. Yazılamazsa nedeni bildirilir.
pub fn report(kind: &str, detail: &str) {
    let Some(dir) = report_dir() else {
        eprintln!("nvgui: tanı raporu yazılamadı: HOME tanımlı değil");
        return;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    match write_in(&dir, now, kind, detail) {
        Ok(path) => eprintln!("nvgui: tanı raporu: {}", path.display()),
        Err(err) => eprintln!("nvgui: tanı raporu yazılamadı ({}): {err}", dir.display()),
    }
}

/// Var olan panik kancasından (stderr çıktısı) sonra rapor yazar.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("bilinmeyen panik");
        let location = info
            .location()
            .map_or_else(String::new, ToString::to_string);
        let thread = std::thread::current();
        report(
            "panik",
            &format!(
                "iş parçacığı: {}\nyer: {location}\nileti: {}\n{}",
                thread.name().unwrap_or("?"),
                redact(message),
                Backtrace::force_capture()
            ),
        );
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_newest_ten_and_redacts_quoted_text() {
        let dir = std::env::temp_dir().join(format!("nvgui-crash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for i in 0..13 {
            write_in(&dir, Duration::new(100 + i, 0), "panik", "x").expect("rapor");
        }
        let mut names: Vec<String> = fs::read_dir(&dir)
            .expect("dizin")
            .map(|e| e.expect("girdi").file_name().into_string().expect("ad"))
            .collect();
        names.sort();
        assert_eq!(names.len(), MAX_REPORTS);
        assert!(names[0].starts_with("000000000103-"), "{names:?}");
        fs::remove_dir_all(&dir).expect("temizlik");

        assert_eq!(
            redact("byte index 3 is out of bounds of `gizli metin`"),
            "byte index 3 is out of bounds of "
        );
        assert!(redact(&"ş".repeat(999)).chars().count() == MAX_MESSAGE);
    }
}
