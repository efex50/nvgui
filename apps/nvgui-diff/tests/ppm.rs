//! Üreticinin `--ppm` çıktısı: görünümler, farklı boyut ve eksik sayfa.
//! PDF testi `NVGUI_PDFIUM_LIB` ya da `target/pdfium` ister (`scripts/fetch-pdfium`).
use std::{fs, path::PathBuf, process::Command};

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nvgui-diff-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn write(&self, name: &str, data: impl AsRef<[u8]>) -> String {
        let path = self.0.join(name);
        fs::write(&path, data).unwrap();
        path.to_str().unwrap().to_owned()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Shot {
    data: Vec<u8>,
    width: usize,
    status: serde_json::Value,
}
impl Shot {
    fn take(dir: &Dir, old: &str, new: &str, (w, h): (usize, usize), keys: &str) -> Self {
        let out = dir.0.join("kare.ppm");
        let pdfium = std::env::var_os("NVGUI_PDFIUM_LIB").unwrap_or_else(|| {
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../target/pdfium/lib/libpdfium.so"
            )
            .into()
        });
        let result = Command::new("timeout")
            .args([
                "20",
                env!("CARGO_BIN_EXE_nvgui-diff"),
                old,
                new,
                "--keys",
                keys,
            ])
            .args(["--size", &format!("{w}x{h}"), "--ppm"])
            .arg(&out)
            .env("NVGUI_PDFIUM_LIB", pdfium)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let file = fs::read(out).unwrap();
        let header = format!("P6\n{w} {h}\n255\n");
        assert!(file.starts_with(header.as_bytes()));
        Self {
            data: file[header.len()..].to_vec(),
            width: w,
            status: serde_json::from_slice(&result.stdout).unwrap(),
        }
    }
    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.width + x) * 3;
        self.data[i..i + 3].try_into().unwrap()
    }
    fn count(&self, x: std::ops::Range<usize>, color: [u8; 3]) -> usize {
        let h = self.data.len() / 3 / self.width;
        x.flat_map(|x| (0..h).map(move |y| (x, y)))
            .filter(|&(x, y)| self.at(x, y) == color)
            .count()
    }
}

fn svg(w: u32, h: u32, color: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><rect width="{w}" height="{h}" fill="{color}"/></svg>"#
    )
}

#[test]
fn three_views_with_different_sizes() {
    let dir = Dir::new("boyut");
    let a = dir.write("-eski boş `x`.svg", svg(100, 100, "#f00"));
    let b = dir.write("yeni.svg", svg(100, 50, "#00f"));
    let side = Shot::take(&dir, &a, &b, (204, 100), "1");
    assert_eq!(side.at(50, 25), [255, 0, 0]);
    assert_eq!(side.at(154, 25), [0, 0, 255]);
    // Eskide fazla olan alt yarı turuncuyla boyalı, yenide taralı.
    assert_eq!(side.at(50, 75), [255, 67, 0]);
    assert_ne!(side.at(154, 75), side.at(50, 75));
    assert_eq!(side.status["view"], 1);
    let slider = Shot::take(&dir, &a, &b, (100, 100), "2");
    assert_eq!(slider.at(25, 25), [255, 0, 0]);
    assert_eq!(slider.at(75, 25), [0, 0, 255]);
    assert_eq!(slider.at(50, 25), [255; 3]);
    let moved = Shot::take(&dir, &a, &b, (100, 100), "2,l,l,l,l,l,l,l,l,l,l,l,l,l,l,l");
    assert_eq!(moved.at(75, 25), [255, 0, 0]);
    let diff = Shot::take(&dir, &a, &b, (100, 100), "3");
    assert!(
        diff.at(25, 25)[0] > 200 && diff.at(25, 25)[2] > 150,
        "{:?}",
        diff.at(25, 25)
    );
    assert_eq!(diff.at(25, 75), [255, 150, 0]);
    assert_eq!(diff.status["percent"], 100.0);
    assert_eq!(diff.status["threshold"], 16);
}

#[test]
fn threshold_changes_percent() {
    let dir = Dir::new("esik");
    let a = dir.write("a.svg", svg(40, 40, "#646464"));
    let b = dir.write("b.svg", svg(40, 40, "#786464"));
    assert_eq!(
        Shot::take(&dir, &a, &b, (40, 40), "3").status["percent"],
        100.0
    );
    let after = Shot::take(&dir, &a, &b, (40, 40), "3,+");
    assert_eq!(after.status["percent"], 0.0);
    assert_eq!(after.status["threshold"], 20);
}

#[test]
fn missing_file_and_broken_file() {
    let dir = Dir::new("eksik");
    let a = dir.write("a.svg", svg(200, 100, "#123456"));
    let shot = Shot::take(&dir, "-", &a, (404, 100), "");
    assert_eq!(shot.status["missing"], "old");
    assert!(shot.count(0..200, [255; 3]) > 100);
    assert_eq!(shot.count(204..404, [255; 3]), 0);
    let bad = dir.write("bozuk.png", "png değil");
    let shot = Shot::take(&dir, &bad, &a, (40, 40), "");
    assert!(
        shot.status["error"]
            .as_str()
            .unwrap()
            .contains("Eski sürüm açılamadı"),
        "{}",
        shot.status
    );
}

fn pdf(words: &[&str]) -> Vec<u8> {
    let kids: String = (0..words.len())
        .map(|i| format!("{} 0 R ", 4 + i * 2))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Count {} /Kids [{kids}] /MediaBox [0 0 200 200] >>",
            words.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for (i, word) in words.iter().enumerate() {
        let stream = format!("BT /F 40 Tf 20 100 Td ({word}) Tj ET");
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /Resources << /Font << /F 3 0 R >> >> /Contents {} 0 R >>",
            5 + i * 2
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
    }
    let xref = out.len();
    out += &format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for offset in offsets {
        out += &format!("{offset:010} 00000 n \n");
    }
    out += &format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    );
    out.into_bytes()
}

#[test]
fn inserted_pdf_page_is_aligned() {
    let dir = Dir::new("pdf");
    let old = dir.write("eski.pdf", pdf(&["Bir", "Iki", "Uc"]));
    let new = dir.write("yeni.pdf", pdf(&["Bir", "Eklenen", "Iki", "Uc"]));
    let size = (804, 400);
    let first = Shot::take(&dir, &old, &new, size, "");
    assert_eq!(first.status["pages"], 4, "{}", first.status);
    assert_eq!(first.status["percent"], 0.0);
    let added = Shot::take(&dir, &old, &new, size, "J");
    assert_eq!(added.status["page"], 2);
    assert_eq!(added.status["missing"], "old");
    // Sol bölmede uyarının siyah zemini var, sağdaki yeni sayfa "fazla" diye boyalı.
    assert!(added.count(0..400, [0; 3]) > 500);
    assert_eq!(added.at(600, 20), [255, 207, 140]);
    for (keys, page) in [("J,J", 3), ("J,J,J", 4), ("J,J,J,J,J", 4)] {
        let shot = Shot::take(&dir, &old, &new, size, keys);
        assert_eq!(shot.status["page"], page);
        assert_eq!(shot.status["missing"], serde_json::Value::Null);
        assert_eq!(shot.status["percent"], 0.0, "{keys}");
    }
    assert_eq!(
        Shot::take(&dir, &old, &new, size, "J,K,K").status["page"],
        1
    );
}
