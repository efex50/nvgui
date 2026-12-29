//! Sistem fontlarının diskte tutulan listesi. Tarama her font dosyasını açar ve `fc-match`
//! çalıştırır; liste, font klasörleri ve fontconfig ayarları değişmediği sürece bunları atlar.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

use cosmic_text::fontdb::{self, Database, FaceInfo, Language, Source, Stretch, Style, Weight};

const HEADER: &str = "nvgui-font-listesi 1";
/// Sonucu değiştirebilen ortam değişkenleri.
const ENV: [&str; 10] = [
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "FONTCONFIG_FILE",
    "FONTCONFIG_PATH",
    "FONTCONFIG_SYSROOT",
    "FC_LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LANG",
];

pub(crate) struct Cached {
    pub(crate) db: Database,
    pub(crate) default_mono: Option<String>,
}

pub(crate) fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?;
    Some(base.join("nvgui/fonts"))
}

fn environment() -> String {
    let mut out = String::new();
    for name in ENV {
        let value = std::env::var_os(name);
        let _ = write!(out, "{name}={value:?};");
    }
    out
}

/// Değişim damgası; olmayan yol da izlenir ki sonradan oluşunca fark edilsin.
fn stamp(path: &Path) -> u128 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

pub(crate) fn load(path: &Path) -> Option<Cached> {
    parse(&std::fs::read_to_string(path).ok()?, &environment())
}

fn parse(text: &str, environment: &str) -> Option<Cached> {
    let mut lines = text.lines();
    if lines.next()? != HEADER || lines.next()? != environment {
        return None;
    }
    let mut db = Database::new();
    let mut default_mono = None;
    for line in lines {
        let mut f = line.split('\t');
        match f.next()? {
            "izle" => {
                let expected: u128 = f.next()?.parse().ok()?;
                if stamp(Path::new(f.next()?)) != expected {
                    return None;
                }
            }
            "mono" => default_mono = Some(f.next()?.to_owned()),
            "yuz" => {
                let source = Source::File(PathBuf::from(f.next()?));
                let index = f.next()?.parse().ok()?;
                let weight = Weight(f.next()?.parse().ok()?);
                let style = match f.next()? {
                    "0" => Style::Normal,
                    "1" => Style::Italic,
                    "2" => Style::Oblique,
                    _ => return None,
                };
                let stretch = STRETCHES.get(f.next()?.parse::<usize>().ok()?).copied()?;
                let monospaced = f.next()? == "1";
                let post_script_name = f.next()?.to_owned();
                // Dil yalnızca bilgi amaçlıdır; aile adları özgün sırasındadır.
                let families = f
                    .map(|name| (name.to_owned(), Language::Unknown))
                    .collect::<Vec<_>>();
                db.push_face_info(FaceInfo {
                    id: fontdb::ID::dummy(),
                    source,
                    index,
                    families,
                    post_script_name,
                    style,
                    weight,
                    stretch,
                    monospaced,
                });
            }
            // Dosya sonu işareti yoksa yazım yarım kalmıştır.
            "son" => return (!db.is_empty()).then_some(Cached { db, default_mono }),
            _ => return None,
        }
    }
    None
}

const STRETCHES: [Stretch; 9] = [
    Stretch::UltraCondensed,
    Stretch::ExtraCondensed,
    Stretch::Condensed,
    Stretch::SemiCondensed,
    Stretch::Normal,
    Stretch::SemiExpanded,
    Stretch::Expanded,
    Stretch::ExtraExpanded,
    Stretch::UltraExpanded,
];

/// Satır biçimini bozacak bir ad varsa `None`: liste yazılmaz, her açılışta taranır.
fn render(
    db: &Database,
    default_mono: Option<&str>,
    watched: &[(PathBuf, u128)],
    environment: &str,
) -> Option<String> {
    let clean = |s: &str| !s.contains(['\t', '\n', '\r']);
    let mut out = format!("{HEADER}\n{environment}\n");
    if environment.contains(['\n', '\r']) {
        return None;
    }
    for (path, stamp) in watched {
        let path = path.to_str().filter(|p| clean(p))?;
        let _ = writeln!(out, "izle\t{stamp}\t{path}");
    }
    if let Some(mono) = default_mono.filter(|m| clean(m)) {
        let _ = writeln!(out, "mono\t{mono}");
    }
    for face in db.faces() {
        let path = match &face.source {
            Source::File(path) | Source::SharedFile(path, _) => path,
            Source::Binary(_) => return None,
        };
        let path = path.to_str().filter(|p| clean(p))?;
        let style = match face.style {
            Style::Normal => 0,
            Style::Italic => 1,
            Style::Oblique => 2,
        };
        let stretch = STRETCHES.iter().position(|s| *s == face.stretch)?;
        if !clean(&face.post_script_name) {
            return None;
        }
        let _ = write!(
            out,
            "yuz\t{path}\t{}\t{}\t{style}\t{stretch}\t{}\t{}",
            face.index,
            face.weight.0,
            u8::from(face.monospaced),
            face.post_script_name
        );
        for (family, _) in &face.families {
            if !clean(family) {
                return None;
            }
            let _ = write!(out, "\t{family}");
        }
        out.push('\n');
    }
    out.push_str("son\n");
    Some(out)
}

/// Font bulunan klasörler ve ayar dosyaları. Taramadan önce alınır: tarama sürerken
/// değişen klasör eski damgayla yazılır ve sonraki açılışta yeniden taranır.
pub(crate) fn watch() -> Vec<(PathBuf, u128)> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(home.as_ref()?.join(".config")));
    let expand = |path: &Path| match (path.strip_prefix("~"), &home) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_owned(),
    };

    let mut files = vec![
        PathBuf::from("/etc/fonts/fonts.conf"),
        PathBuf::from("/etc/fonts/local.conf"),
    ];
    if let Some(config) = config {
        files.push(config.join("fontconfig/fonts.conf"));
        files.push(config.join("fontconfig/conf.d"));
    }
    files.extend(std::env::var_os("FONTCONFIG_FILE").map(PathBuf::from));

    let mut paths = BTreeSet::new();
    let mut dirs = vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
    ];
    if let Some(home) = &home {
        dirs.push(home.join(".fonts"));
        dirs.push(home.join(".local/share/fonts"));
    }
    for file in files {
        let mut parsed = fontconfig_parser::FontConfig::default();
        if file.is_file() {
            let _ = parsed.merge_config(&file);
        }
        dirs.extend(parsed.dirs.iter().map(|d| expand(&d.path)));
        for used in parsed.config_files {
            // `conf.d` klasörünün kendisi de izlenir: yeni eklenen dosya yalnızca orada görünür.
            paths.extend(used.parent().map(Path::to_owned));
            paths.insert(used);
        }
        paths.extend(file.parent().map(Path::to_owned));
        paths.insert(file);
    }
    while let Some(dir) = dirs.pop() {
        if !paths.insert(dir.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        dirs.extend(
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir() || t.is_symlink()))
                .map(|e| e.path())
                .filter(|p| p.is_dir()),
        );
    }
    paths
        .into_iter()
        .map(|path| {
            let stamp = stamp(&path);
            (path, stamp)
        })
        .collect()
}

pub(crate) fn store(
    path: &Path,
    db: &Database,
    default_mono: Option<&str>,
    watched: &[(PathBuf, u128)],
) {
    let Some(text) = render(db, default_mono, watched, &environment()) else {
        return;
    };
    let Some(dir) = path.parent() else { return };
    // Aynı anda açılan iki pencere birbirinin yarım dosyasını görmesin.
    let tmp = dir.join(format!("fonts.{}", std::process::id()));
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&tmp, text))
        .and_then(|()| std::fs::rename(&tmp, path));
    if let Err(err) = written {
        let _ = std::fs::remove_file(&tmp);
        tracing::debug!(%err, "font listesi yazılamadı");
    }
}

/// Dosyası ilk istendiğinde açılan ve bir daha kapatılmayan font. fontdb, eşleştirme sırasında
/// her yazı biçimi için bütün dosyaları yeniden açar; böyle bir kez açılır.
struct LazyFile {
    path: PathBuf,
    data: OnceLock<Option<memmap2::Mmap>>,
}

impl AsRef<[u8]> for LazyFile {
    fn as_ref(&self) -> &[u8] {
        self.data
            .get_or_init(|| {
                let file = std::fs::File::open(&self.path).ok()?;
                // SAFETY: fontdb'nin yaptığının aynısı. Paket yöneticileri font dosyasını
                // yerinde değiştirmez, yenisini koyar; eldeki eşleme eski içeriği görür.
                unsafe { memmap2::Mmap::map(&file) }.ok()
            })
            .as_deref()
            // Okunamayan dosya boş görünür ve bozuk font gibi atlanır.
            .unwrap_or_default()
    }
}

pub(crate) fn open_once(db: &Database) -> Vec<FaceInfo> {
    let mut files: HashMap<PathBuf, Arc<LazyFile>> = HashMap::new();
    db.faces()
        .cloned()
        .map(|mut face| {
            if let Source::File(path) = &face.source {
                let file = files.entry(path.clone()).or_insert_with(|| {
                    Arc::new(LazyFile {
                        path: path.clone(),
                        data: OnceLock::new(),
                    })
                });
                face.source = Source::SharedFile(path.clone(), file.clone());
            }
            face
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system_db() -> Database {
        let mut db = Database::new();
        db.load_system_fonts();
        db
    }

    fn describe(db: &Database) -> Vec<String> {
        db.faces()
            .map(|f| {
                let path = match &f.source {
                    Source::File(p) | Source::SharedFile(p, _) => p.clone(),
                    Source::Binary(_) => PathBuf::new(),
                };
                let names: Vec<_> = f.families.iter().map(|(n, _)| n).collect();
                format!(
                    "{path:?} {} {names:?} {} {:?} {:?} {:?} {}",
                    f.index, f.post_script_name, f.style, f.weight, f.stretch, f.monospaced
                )
            })
            .collect()
    }

    #[test]
    fn round_trip_keeps_every_face_in_order() {
        let db = system_db();
        let text = render(&db, Some("Deneme Mono"), &watch(), "ortam").expect("yazılabilir");
        let back = parse(&text, "ortam").expect("okunabilir");
        assert_eq!(describe(&db), describe(&back.db));
        assert_eq!(back.default_mono.as_deref(), Some("Deneme Mono"));
    }

    #[test]
    fn changed_directory_environment_or_torn_file_is_rejected() {
        let dir = std::env::temp_dir().join(format!("nvgui-fontcache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("klasör");
        let missing = dir.join("sonradan");
        let watched = vec![
            (dir.clone(), stamp(&dir)),
            (missing.clone(), stamp(&missing)),
        ];
        let text = render(&system_db(), None, &watched, "ortam").expect("yazılabilir");
        assert!(parse(&text, "ortam").is_some());
        assert!(parse(&text, "başka").is_none());
        assert!(parse(text.trim_end_matches("son\n"), "ortam").is_none());
        assert!(parse("çöp\n", "ortam").is_none());
        std::fs::create_dir(&missing).expect("yeni klasör");
        assert!(parse(&text, "ortam").is_none());
        std::fs::remove_dir(&missing).expect("temizlik");
        std::fs::remove_dir(&dir).expect("temizlik");
    }
}
