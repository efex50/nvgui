//! Vulkan yükleyicisi kurulu bütün ekran kartı sürücülerini açar (Fedora'da 13 tane, ~25 ms).
//! Burada yalnızca takılı kartların sürücüleri seçilir.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

pub const ENV: &str = "VK_DRIVER_FILES";

static LIMITED: OnceLock<()> = OnceLock::new();
static LIFTED: AtomicBool = AtomicBool::new(false);

/// `ENV` için değer. Kullanıcı kendi seçimini yaptıysa ya da takılı kartlardan birinin
/// sürücüsü bilinmiyorsa `None`: yükleyici her zamanki gibi hepsine bakar.
#[must_use]
pub fn choose() -> Option<String> {
    let user = [
        ENV,
        "VK_ICD_FILENAMES",
        "VK_ADD_DRIVER_FILES",
        "VK_LOADER_DRIVERS_SELECT",
        "VK_LOADER_DRIVERS_DISABLE",
        "WGPU_BACKEND",
        // İkinci kartı isteyen kullanıcı.
        "DRI_PRIME",
        "MESA_VK_DEVICE_SELECT",
        "__NV_PRIME_RENDER_OFFLOAD",
    ];
    if user.iter().any(|name| std::env::var_os(name).is_some()) {
        return None;
    }
    let dirs = ["/etc/vulkan/icd.d", "/usr/share/vulkan/icd.d"].map(PathBuf::from);
    let files = select(Path::new("/sys/class/drm"), Path::new("/dev/dri"), &dirs)?;
    Some(files.join(":"))
}

/// Seçimin yapıldığını işaretler; `clean` bundan sonra değişkeni çocuklardan siler.
pub fn mark_limited() {
    let _ = LIMITED.set(());
}

/// Seçilen sürücüler kartı açamadı: sınırı kaldırır, yükleyici yazılımsal çizim dahil hepsine
/// bakar. Kaldırılacak sınır yoksa `false`.
pub fn lift_limit() -> bool {
    if LIMITED.get().is_none() || LIFTED.swap(true, Ordering::AcqRel) {
        return false;
    }
    // SAFETY: Rust tarafındaki okumalar std'nin kilidindedir; C tarafında glibc `getenv`i
    // `setenv`/`unsetenv` ile aynı anda çağrılabilir (2.41 ve sonrası).
    unsafe { std::env::remove_var(ENV) };
    true
}

/// Seçim yalnızca nvgui içindir; açtığımız programlar kendi sürücüsünü seçer.
pub fn clean(cmd: &mut Command) -> &mut Command {
    if LIMITED.get().is_some() {
        cmd.env_remove(ENV);
    }
    cmd
}

fn select(drm: &Path, dev: &Path, dirs: &[PathBuf]) -> Option<Vec<String>> {
    let mut cards: Vec<_> = std::fs::read_dir(drm)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
        .collect();
    // Çift kartlı laptopta boştaki ikinci kart uyur ve uyanması uzun sürebilir. Ekranı süren
    // kart belliyse öbürüne hiç dokunulmaz.
    let drives_screen = |e: &std::fs::DirEntry| {
        std::fs::read_to_string(e.path().join("device/boot_vga")).is_ok_and(|v| v.trim() == "1")
    };
    if cards.iter().any(drives_screen) {
        cards.retain(drives_screen);
    }
    let mut wanted: Vec<&str> = Vec::new();
    for entry in cards {
        // Kart görünüyor ama açılamıyorsa (konteyner, izin) yazılımsal çizim gerekebilir.
        std::fs::File::options()
            .read(true)
            .write(true)
            .open(dev.join(entry.file_name()))
            .ok()?;
        let vendor = std::fs::read_to_string(entry.path().join("device/vendor")).ok()?;
        wanted.extend(match vendor.trim() {
            "0x1002" => ["radeon"].as_slice(),
            "0x8086" => &["intel", "intel_hasvk"],
            "0x10de" => &["nvidia", "nouveau"],
            _ => return None,
        });
    }
    let mut found = Vec::new();
    let mut names = Vec::new();
    for file in dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()) {
        for path in file.flatten().map(|e| e.path()) {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some((name, rest)) = name.split_once("_icd.") else {
                continue;
            };
            let arch = format!("{}.json", std::env::consts::ARCH);
            if !wanted.contains(&name) || (rest != "json" && rest != arch) {
                continue;
            }
            found.push(path.to_str().filter(|p| !p.contains(':'))?.to_owned());
            names.push(name.to_owned());
        }
    }
    // Her kartın en az bir sürücüsü bulunmalı; yoksa kart sessizce kaybolur.
    let has = |name: &str| names.iter().any(|n| n == name);
    let complete = wanted.iter().all(|name| match *name {
        "intel" | "intel_hasvk" => has("intel") || has("intel_hasvk"),
        "nvidia" | "nouveau" => has("nvidia") || has("nouveau"),
        other => has(other),
    });
    found.sort();
    (complete && !found.is_empty()).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_only_installed_cards_and_gives_up_when_unsure() {
        let root = std::env::temp_dir().join(format!("nvgui-drivers-{}", std::process::id()));
        let (drm, dev, icd) = (root.join("drm"), root.join("dev"), root.join("icd"));
        std::fs::create_dir_all(&icd).expect("klasör");
        std::fs::create_dir_all(&dev).expect("klasör");
        let arch = std::env::consts::ARCH;
        for name in ["radeon", "intel", "intel_hasvk", "lvp"] {
            std::fs::write(icd.join(format!("{name}_icd.{arch}.json")), "{}").expect("dosya");
        }
        std::fs::write(icd.join("radeon_icd.i686.json"), "{}").expect("dosya");
        let card = |node: &str, vendor: &str| {
            let dir = drm.join(node).join("device");
            std::fs::create_dir_all(&dir).expect("klasör");
            std::fs::write(dir.join("vendor"), vendor).expect("dosya");
            std::fs::write(dev.join(node), "").expect("dosya");
        };
        let icds = [root.join("yok"), icd.clone()];
        let names = || -> Option<Vec<String>> {
            Some(
                select(&drm, &dev, &icds)?
                    .iter()
                    .filter_map(|p| Some(Path::new(p).file_name()?.to_str()?.to_owned()))
                    .collect(),
            )
        };
        assert_eq!(names(), None, "drm yok");
        std::fs::create_dir_all(&drm).expect("klasör");
        assert_eq!(names(), None, "kart yok");
        card("card0", "0xffff\n");
        card("renderD128", "0x1002\n");
        assert_eq!(names(), Some(vec![format!("radeon_icd.{arch}.json")]));
        card("renderD129", "0x8086\n");
        assert_eq!(names().map(|n| n.len()), Some(3), "iki kart");
        card("renderD130", "0x10de\n");
        assert_eq!(names(), None, "NVIDIA sürücüsü kurulu değil");
        card("renderD130", "0x1234\n");
        assert_eq!(names(), None, "bilinmeyen kart");
        std::fs::remove_dir_all(drm.join("renderD130")).expect("temizlik");
        assert!(names().is_some());
        std::fs::remove_file(dev.join("renderD128")).expect("temizlik");
        assert_eq!(names(), None, "kart açılamıyor");
        std::fs::write(drm.join("renderD128/device/boot_vga"), "0\n").expect("dosya");
        std::fs::write(drm.join("renderD129/device/boot_vga"), "1\n").expect("dosya");
        assert_eq!(
            names().map(|n| n.iter().all(|n| n.starts_with("intel"))),
            Some(true),
            "uyuyan AMD kartına dokunulmaz"
        );
        std::fs::remove_dir_all(&root).expect("temizlik");
    }
}
