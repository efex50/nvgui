//! SyncTeX(5) kayıtları. Başlangıç sol üstte, uzunluklar PDF puntosu.
use flate2::read::GzDecoder;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

const LIMIT: u64 = 64 * 1024 * 1024;
const BAD: &str = "SyncTeX verisi bozuk";
const LARGE: &str = "SyncTeX sınırı aşıldı";
const SP: f64 = 65781.76;

#[derive(Debug)]
struct Record {
    page: usize,
    tag: u32,
    line: u32,
    col: u32,
    rect: [f64; 4],
    container: bool,
    /// İçinde bulunduğu metin satırı. Kayıtların kendisi çoğunlukla kelime aralığıdır.
    row: Option<[f64; 4]>,
}

#[derive(Debug)]
pub struct Index {
    files: HashMap<u32, PathBuf>,
    records: Vec<Record>,
    base: PathBuf,
}

fn normalize(base: &Path, name: &Path) -> PathBuf {
    let mut path = PathBuf::new();
    for c in base.join(name).components() {
        match c {
            std::path::Component::ParentDir => {
                path.pop();
            }
            std::path::Component::CurDir => {}
            _ => path.push(c),
        }
    }
    path
}

fn integer(v: &str) -> Result<i32, &'static str> {
    v.parse().map_err(|_| BAD)
}
fn number(v: &str) -> Result<u32, &'static str> {
    v.parse().map_err(|_| BAD)
}

impl Index {
    pub fn load(pdf: &Path) -> Result<Self, &'static str> {
        let path = ["synctex.gz", "synctex"]
            .map(|ext| pdf.with_extension(ext))
            .into_iter()
            .find(|p| p.is_file())
            .ok_or("SyncTeX verisi yok")?;
        let f = File::open(&path).map_err(|_| "SyncTeX okunamadı")?;
        if f.metadata().map_err(|_| BAD)?.len() > LIMIT {
            return Err(LARGE);
        }
        let base = path.parent().ok_or(BAD)?;
        if path.extension().is_some_and(|s| s == "gz") {
            Self::parse(base, GzDecoder::new(f))
        } else {
            Self::parse(base, f)
        }
    }

    pub fn parse(base: &Path, input: impl Read) -> Result<Self, &'static str> {
        let mut reader = BufReader::new(input);
        let mut files = HashMap::new();
        let mut records = Vec::new();
        let mut page = 0;
        let (mut mag, mut unit, mut ox, mut oy) = (1000, 1, 0, 0);
        let (mut header, mut content, mut output, mut post) = (false, false, false, false);
        let mut last_y = None;
        let mut line = String::new();
        let mut total = 0;
        let mut boxes: Vec<(u8, Option<[f64; 4]>)> = Vec::new();
        loop {
            line.clear();
            let n = reader
                .by_ref()
                .take(16385)
                .read_line(&mut line)
                .map_err(|_| BAD)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > LIMIT || n > 16384 {
                return Err(LARGE);
            }
            let s = line.trim_end_matches(['\r', '\n']);
            if post {
                continue;
            }
            if let Some(raw) = s.strip_prefix("Input:") {
                let (id, path) = raw.split_once(':').ok_or(BAD)?;
                if files.len() >= 16384 || path.len() > 4096 {
                    return Err(LARGE);
                }
                if path.is_empty() || path.contains('\0') {
                    return Err(BAD);
                }
                files.insert(number(id)?, normalize(base, Path::new(path)));
            } else if !content {
                if let Some((key, v)) = s.split_once(':') {
                    match key {
                        "SyncTeX Version" => header = number(v)? == 1,
                        "Output" => output = v == "pdf",
                        "Magnification" => mag = integer(v)?,
                        "Unit" => unit = integer(v)?,
                        "X Offset" => ox = integer(v)?,
                        "Y Offset" => oy = integer(v)?,
                        "Content" => {
                            if !header || !output || mag <= 0 || unit <= 0 {
                                return Err(BAD);
                            }
                            content = true;
                        }
                        _ => {}
                    }
                }
            } else if s == "Postamble:" {
                if page != 0 {
                    return Err(BAD);
                }
                post = true;
            } else if let Some(p) = s.strip_prefix('{') {
                if page != 0 {
                    return Err(BAD);
                }
                page = number(p)? as usize;
                if page == 0 {
                    return Err(BAD);
                }
            } else if let Some(p) = s.strip_prefix('}') {
                if page == 0 || number(p)? as usize != page || !boxes.is_empty() {
                    return Err(BAD);
                }
                page = 0;
            } else if page != 0 && !s.is_empty() {
                let kind = s.as_bytes()[0];
                if matches!(kind, b']' | b')') {
                    if boxes.pop().map(|(end, _)| end) != Some(kind) {
                        return Err(BAD);
                    }
                    continue;
                }
                if !b"[(hvxkg$rf".contains(&kind) {
                    continue;
                }
                let mut fields = s[1..].split(':');
                let link = fields.next().ok_or(BAD)?;
                let (x, y) = fields.next().and_then(|p| p.split_once(',')).ok_or(BAD)?;
                let x = f64::from(integer(x)?);
                let y = if y == "=" {
                    last_y.ok_or(BAD)?
                } else {
                    integer(y)?
                };
                last_y = Some(y);
                if kind == b'f' {
                    continue;
                }
                let mut src = link.split(',');
                let tag = number(src.next().ok_or(BAD)?)?;
                let row = integer(src.next().ok_or(BAD)?)?.unsigned_abs();
                let col = src.next().map(integer).transpose()?.unwrap_or(0).max(0) as u32;
                let container = matches!(kind, b'[' | b'(');
                let mut size = fields.next().unwrap_or("").split(',');
                let mut dim = || integer(size.next().ok_or(BAD)?).map(f64::from);
                let u = f64::from(unit) / SP;
                let k = u * f64::from(mag) / 1000.;
                let x = x * k + f64::from(ox) * u;
                let y = f64::from(y) * k + f64::from(oy) * u;
                let (x2, h, d) = match kind {
                    b'[' | b'(' | b'v' | b'h' | b'r' => (x + dim()? * k, dim()? * k, dim()? * k),
                    b'k' => (x - dim()? * k, 9., 2.),
                    _ => (x + 3., 9., 2.),
                };
                let mut text_row = boxes.last().and_then(|(_, row)| *row);
                if container {
                    if boxes.len() >= 1024 {
                        return Err(LARGE);
                    }
                    // Formül kutuları satırın içindedir; en dıştaki yatay kutu satırdır.
                    if kind == b'[' {
                        text_row = None;
                    } else if text_row.is_none() && x2 > x && h + d > 0. {
                        text_row = Some([x, y - h, x2, y + d]);
                    }
                    boxes.push((if kind == b'[' { b']' } else { b')' }, text_row));
                }
                if row == 0 || tag == 0 {
                    continue;
                }
                let rect = [
                    x.min(x2),
                    y - h,
                    x.max(x2).max(x.min(x2) + 1.),
                    (y + d).max(y - h + 1.),
                ];
                if records.len() >= 1_000_000 {
                    return Err(LARGE);
                }
                records.push(Record {
                    page,
                    tag,
                    line: row,
                    col,
                    rect,
                    container,
                    row: text_row,
                });
            }
        }
        if !post || records.is_empty() || !records.iter().any(|r| files.contains_key(&r.tag)) {
            return Err(BAD);
        }
        Ok(Self {
            files,
            records,
            base: base.into(),
        })
    }

    pub fn forward(&self, file: &Path, line: u32, col: u32) -> Option<(usize, Vec<[f64; 4]>)> {
        let path = normalize(&self.base, file);
        let tags: std::collections::HashSet<_> = self
            .files
            .iter()
            .filter(|(_, p)| **p == path)
            .map(|(&t, _)| t)
            .collect();
        let cost = |r: &Record| {
            (
                r.line.abs_diff(line),
                if r.col == 0 {
                    u32::MAX
                } else {
                    r.col.abs_diff(col)
                },
                r.container,
            )
        };
        let matches = || self.records.iter().filter(|r| tags.contains(&r.tag));
        let best = matches().min_by_key(|r| cost(r))?;
        let mut rects: Vec<[f64; 4]> = Vec::new();
        for r in matches()
            .filter(|r| r.page == best.page && r.line == best.line && cost(r) == cost(best))
            .take(4096)
        {
            let rect = r.row.unwrap_or(r.rect);
            if rects.last() != Some(&rect) {
                rects.push(rect);
            }
        }
        Some((best.page, rects))
    }

    pub fn reverse(&self, page: usize, x: f64, y: f64) -> Option<(&Path, u32)> {
        let to = |[l, t, b, d]: [f64; 4]| (x - x.clamp(l, b)).hypot(y - y.clamp(t, d));
        // Önce tıklanan satır, sonra içindeki en yakın kayıt: paragrafın kendisi bitiş
        // satırına yazıldığından kutular ancak başka kayıt yoksa seçilir.
        let distance = |r: &Record| {
            let row = r.row.map_or(1000., |row| to(row) * 1000.);
            row + to(r.rect) + if r.container { 500. } else { 0. }
        };
        let hit = self
            .records
            .iter()
            .filter(|r| r.page == page && self.files.contains_key(&r.tag))
            .min_by(|a, b| {
                distance(a).total_cmp(&distance(b)).then_with(|| {
                    let area = |r: &Record| (r.rect[2] - r.rect[0]) * (r.rect[3] - r.rect[1]);
                    area(a).total_cmp(&area(b))
                })
            })?;
        Some((self.files.get(&hit.tag)?, hit.line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    const DATA: &str = "SyncTeX Version:1\nInput:1:./ana.tex\nOutput:pdf\nMagnification:2000\nUnit:2\nX Offset:32891\nY Offset:0\nContent:\n!80\n{1\n[1,1:0,0:999,100,0\n(1,2:0,0:100,30,0\nx1,2:12,=\n)\n]\n}1\nInput:2:./alt/çağ.tex\n{2\nh2,9,1:32891,1644544:164454,164454,32891\nv2,9,8:1644544,=:164454,164454,32891\nk2,10:4000000,=:200\ng2,11:5000000,=\n$2,12:6000000,=\n}2\nPostamble:\nCount:13\nPost scriptum:\n";
    #[test]
    fn multi_file_gzip_columns_offsets_and_reload() {
        let base = std::env::temp_dir();
        let pdf = base.join(format!("synctex-{}.pdf", std::process::id()));
        let gz = pdf.with_extension("synctex.gz");
        let mut enc =
            flate2::write::GzEncoder::new(File::create(&gz).unwrap(), flate2::Compression::fast());
        enc.write_all(DATA.as_bytes()).unwrap();
        enc.finish().unwrap();
        let idx = Index::load(&pdf).unwrap();
        std::fs::remove_file(gz).unwrap();
        let path = base.join("alt/çağ.tex");
        let (page, rects) = idx.forward(&path, 9, 8).unwrap();
        assert_eq!(page, 2);
        assert!((rects[0][0] - 101.).abs() < 0.01 && (rects[0][1] - 90.).abs() < 0.01);
        assert_eq!(idx.reverse(2, 105., 96.), Some((path.as_path(), 9)));
        assert_eq!(idx.forward(Path::new("./ana.tex"), 2, 0).unwrap().0, 1);
        assert!(idx.forward(Path::new("çağ.tex"), 9, 0).is_none());
        let plain = pdf.with_extension("synctex");
        std::fs::write(&plain, DATA.replace("2,9,", "2,31,")).unwrap();
        assert_eq!(
            Index::load(&pdf).unwrap().reverse(2, 105., 96.).unwrap().1,
            31
        );
        std::fs::remove_file(plain).unwrap();
        assert!(Index::load(&pdf).is_err());
    }
    #[test]
    fn corrupt_and_oversized_are_bounded() {
        for data in [
            DATA.replace("Unit:2", "Unit:0"),
            DATA.replace("}2", "}3"),
            DATA.replace("Postamble:", ""),
            "x".repeat(17000),
        ] {
            assert!(Index::parse(Path::new("/"), data.as_bytes()).is_err());
        }
        assert_eq!(
            Index::parse(Path::new("/"), std::io::repeat(b'x')).unwrap_err(),
            LARGE
        );
    }

    /// Beklenenler TeX Live'ın `synctex view` aracından; dosya `pdflatex -synctex=1` çıktısı.
    #[test]
    fn real_latex_output_matches_the_official_tool() {
        let raw = include_bytes!("../tests/fixtures/latex.synctex.gz");
        let index = Index::parse(Path::new("/t"), flate2::read::GzDecoder::new(&raw[..])).unwrap();
        for (file, line, page, bottom, height) in [
            ("/t/main.tex", 3, 1, 136.70, 8.86),
            ("/t/main.tex", 7, 2, 136.70, 8.86),
            ("/t/bolum.tex", 3, 1, 160.61, 10.05),
        ] {
            let (got, rects) = index.forward(Path::new(file), line, 1).unwrap();
            assert_eq!(got, page);
            assert_eq!(rects.len(), 1, "{rects:?}");
            for (got, want) in
                rects[0]
                    .iter()
                    .zip([133.77, bottom - height, 133.77 + 343.71, bottom])
            {
                assert!((got - want).abs() < 0.1, "{file}:{line}: {rects:?}");
            }
            let (back, at) = index.reverse(page, 200.0, bottom - 3.0).unwrap();
            assert!(back.ends_with(Path::new(file).file_name().unwrap()));
            assert_eq!(at, line);
        }
    }
}
