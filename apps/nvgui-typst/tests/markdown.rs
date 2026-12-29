use nvgui_typst::compiler::{
    ClickAction, CompileOutput, CompiledDoc, CompilerHandle, Frontend, resolve_click,
    resolve_cursor,
};
use nvgui_typst::markdown::frontend::MarkdownFrontend;
use nvgui_typst::markdown::typst_str;
use nvgui_typst::render::{DocLayout, FULL_PAGE_MAX_DIM, PageCache};
use nvgui_typst::world::{PreviewWorld, embedded_fonts};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use typst::introspection::PagedPosition;
use typst::layout::{Frame, FrameItem, Point};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "nvgui md test {} {}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("dizin");
        Self(fs::canonicalize(path).expect("kanonik"))
    }

    fn world(&self) -> PreviewWorld {
        PreviewWorld::with_fonts(&self.0.join("belge.md"), None, embedded_fonts()).expect("world")
    }

    fn build(&self, md: &str) -> CompileOutput {
        let mut world = self.world();
        let mut f = MarkdownFrontend::new(&world, md.to_owned(), None)
            .with_diagram_command("/yok/mmdc", None);
        f.compile(&mut world, Default::default(), 1)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn walk(frame: &Frame, out: &mut Vec<String>, images: &mut usize) {
    for (_, item) in frame.items() {
        match item {
            FrameItem::Group(g) => walk(&g.frame, out, images),
            FrameItem::Text(t) => out.push(t.text.to_string()),
            FrameItem::Image(..) => *images += 1,
            _ => {}
        }
    }
}

fn content(doc: &CompiledDoc) -> (String, usize) {
    let mut out = Vec::new();
    let mut images = 0;
    for page in doc.document.pages() {
        walk(&page.frame, &mut out, &mut images);
    }
    (out.concat(), images)
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn doc(out: CompileOutput) -> CompiledDoc {
    for w in &out.warnings {
        assert!(
            !w.message.contains("belge derlenemedi"),
            "son çare yoluna düşüldü: {w:?}"
        );
    }
    out.compiled.expect("derlenmedi")
}

/// Yinelenebilir sözde rastgele sayı (xorshift).
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

const ATOMS: &[&str] = &[
    "#",
    "@",
    "$",
    "$$",
    "*",
    "_",
    "<",
    ">",
    "\\",
    "\"",
    "'",
    "`",
    "[",
    "]",
    "{",
    "}",
    "(",
    ")",
    "/",
    "//",
    "/*",
    "*/",
    "=",
    "+",
    "-",
    "--",
    "...",
    "~",
    "^",
    "|",
    "!",
    ";",
    ":",
    ".",
    ",",
    "%",
    "&",
    "a",
    "Z",
    "7",
    "ş",
    "İ",
    "€",
    " ",
    "#panic(\"x\")",
    "#import \"@preview/a:1.0.0\"",
    "#read(\"/etc/passwd\")",
    "<etiket>",
    "@ref",
    "=1",
    "1.",
];

#[test]
fn escaped_markdown_text_appears_verbatim() {
    let dir = Dir::new();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..40 {
        let mut text = String::from("x");
        for _ in 0..30 {
            text.push_str(rng.pick(ATOMS));
        }
        text.push('x');
        // Her ASCII noktalama Markdown'da kaçışlanabilir: metin düz metin olarak kalır.
        let md: String = text
            .chars()
            .flat_map(|c| {
                c.is_ascii_punctuation()
                    .then_some('\\')
                    .into_iter()
                    .chain([c])
            })
            .collect();
        let out = dir.build(&md);
        assert!(
            out.warnings.is_empty(),
            "{round} {md:?}: {:?}",
            out.warnings
        );
        let (got, _) = content(&doc(out));
        assert_eq!(squash(&got), squash(&text), "tur {round}: {md:?}");
    }
}

#[test]
fn code_shows_typst_syntax_verbatim() {
    let dir = Dir::new();
    let body = "#panic(\"x\") $$ @a <b> \\ /* \" ''' #read(\"/etc/passwd\")";
    for md in [format!("```\n{body}\n```"), format!("``{body}``")] {
        let (got, _) = content(&doc(dir.build(&md)));
        assert_eq!(squash(&got), squash(body), "{md}");
    }
}

#[test]
fn random_markdown_always_compiles_and_cannot_inject() {
    let dir = Dir::new();
    let mut rng = Rng(12345);
    let blocks = [
        "# ",
        "## ",
        "> ",
        "- ",
        "1. ",
        "- [ ] ",
        "| ",
        "```",
        "~~~",
        "$$",
        "\n",
        "\n\n",
        "    ",
        "![",
        "](",
        "[^a]",
        "[^a]: ",
        "<div>",
        "<!--",
        "-->",
        "---",
        "===",
        "**",
        "__",
        "\\begin{",
        "\\frac",
        "\\end{cases}",
        "```mermaid\ngraph TD\n",
        "mailto:",
        "http://x/",
        "#kök",
    ];
    for round in 0..120 {
        let mut md = String::new();
        for _ in 0..rng.below(50) + 1 {
            if rng.below(3) == 0 {
                md.push_str(rng.pick(&blocks));
            } else {
                md.push_str(rng.pick(ATOMS));
            }
        }
        let out = dir.build(&md);
        assert!(out.compiled.is_some(), "tur {round}: {md:?}");
        doc(out);
    }
    // Yapı karakterleri olmadan yazılan Typst çağrısı metin olarak kalır.
    let (got, _) = content(&doc(dir.build("#panic(\"sizdi\") #let a = 1")));
    assert_eq!(squash(&got), "#panic(\"sizdi\")#leta=1");
}

#[test]
fn deep_and_huge_inputs_do_not_crash() {
    let dir = Dir::new();
    for md in [
        ">".repeat(3000) + " x",
        "- ".repeat(300) + "x",
        "*".repeat(5000),
        "[".repeat(3000),
        format!("${}$", "{".repeat(3000)),
        format!("$${}$$", r"\sqrt{".repeat(500) + &"}".repeat(500)),
        "a\u{0}\u{1b}[31m\u{7f}b".to_owned(),
    ] {
        doc(dir.build(&md));
    }
}

#[test]
fn typst_string_escape() {
    assert_eq!(typst_str("a\"b\\c\nd\u{1}"), "\"a\\\"b\\\\c\\nd\\u{1}\"");
}

const PNG: &[u8] = include_bytes!("../../../examples/markdown/resim.png");

#[test]
fn images_stay_inside_root_and_never_break_the_document() {
    let dir = Dir::new();
    fs::write(dir.0.join("boşluk lu.png"), PNG).expect("png");
    fs::write(dir.0.join("bozuk.png"), b"png degil").expect("bozuk");
    fs::write(dir.0.join("bozuk.svg"), b"<svg").expect("bozuk");
    let outside = Dir::new();
    fs::write(outside.0.join("dis.png"), PNG).expect("png");
    std::os::unix::fs::symlink(outside.0.join("dis.png"), dir.0.join("bag.png")).expect("bağ");

    let ok = dir.build("önce ![a](<boşluk lu.png>) ![b](bo%C5%9Fluk%20lu.png) sonra");
    assert!(ok.warnings.is_empty(), "{:?}", ok.warnings);
    assert_eq!(content(&doc(ok)).1, 2);

    for (url, why) in [
        ("yok.png", "bulunamadı"),
        ("bag.png", "dışında"),
        ("/etc/hostname", "dışında"),
        ("https://example.org/a.png", "uzak"),
        ("bozuk.png", ""),
        ("bozuk.svg", ""),
    ] {
        let out = dir.build(&format!(
            "metin ![alt]({url}) son\n\n![iyi](<boşluk lu.png>)"
        ));
        assert_eq!(out.warnings.len(), 1, "{url}: {:?}", out.warnings);
        assert!(out.warnings[0].message.contains(why), "{:?}", out.warnings);
        let (text, images) = content(&doc(out));
        assert!(text.contains("alt"), "{url}: {text}");
        assert_eq!(images, 1, "{url}: sağlam resim kalmalı");
    }
}

#[test]
fn bad_formula_is_shown_as_code_with_warning() {
    let dir = Dir::new();
    let out = dir.build("iyi $a+b$\n\nkötü $\\yokboyle{x}$ devam\n\n$$\\frac{1}$$");
    assert_eq!(out.warnings.len(), 2, "{:?}", out.warnings);
    assert_eq!(out.warnings[0].line, 2);
    assert_eq!(out.warnings[1].line, 4);
    let (text, _) = content(&doc(out));
    assert!(text.contains("$\\yokboyle{x}$"), "{text}");
    assert!(text.contains("$$\\frac{1}$$"), "{text}");
}

#[test]
fn every_supported_math_command_compiles() {
    let dir = Dir::new();
    for tex in [
        r"\hat{x} \tilde{y} \bar z \vec{v} \dot a \ddot b \check c \breve d \acute e \grave f",
        r"\overline{ab} \underline{c} \overbrace{x+y} \underbrace{z} \cancel{w} \boxed{E}",
        r"\overset{!}{=} \underset{x}{\arg} \stackrel{def}{=} \pmod{n} a \bmod b \tag{1}",
        r"\sin x \cos \log \lim_{x\to0} \max_i \operatorname{rank}(A) \operatorname*{argmin}_x",
        r"\mathbb{R} \mathcal{L} \mathfrak{g} \mathsf{T} \mathtt{x} \mathit{y} \boldsymbol{\beta}",
        r"\left\{ x \middle| x>0 \right\} \left. \frac{d}{dx} \right|_0 \langle a, b \rangle",
        r"\not= \not\in \{ \} \| \lfloor x \rfloor \lceil y \rceil \surd a_{\substack{i<n \\ j}}",
        r"a \, b \: c \; d \! e \quad f \qquad g ~ h \% \# \$ \& \_ x'' f' 3.14 1,5 a/b @ \backslash",
        r"\begin{bmatrix} a & b \\ c \end{bmatrix} \begin{vmatrix} 1 \end{vmatrix} \begin{Vmatrix} v \end{Vmatrix} \begin{Bmatrix} 1 \end{Bmatrix} \begin{array}{cc} 1 & 2 \end{array} \begin{matrix} \end{matrix}",
        r"\begin{align*} x &= 1 \\[4pt] y &= 2 \end{align*}",
    ] {
        let out = dir.build(&format!("$${tex}$$"));
        assert!(out.warnings.is_empty(), "{tex}: {:?}", out.warnings);
        doc(out);
    }
}

#[test]
fn sample_document_renders_everything() {
    let dir = Dir::new();
    fs::write(dir.0.join("resim.png"), PNG).expect("png");
    let md = include_str!("../../../examples/markdown/ornek.md");
    let out = dir.build(md);
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    let compiled = doc(out);
    let (text, images) = content(&compiled);
    assert_eq!(images, 1);
    for want in [
        "nvgui Markdown örneği",
        "def topla",
        "Elma",
        "Geçerli mi?",
        "Kullanıcı",
        "Dipnot metni",
        "bitmiş görev",
        "aksi halde",
    ] {
        assert!(squash(&text).contains(&squash(want)), "{want}: {text}");
    }
    assert!(!text.contains("```") && !text.contains("\\frac"), "{text}");
    // Kod renklendirme: kod bloğunda birden fazla renk kullanılır.
    let mut colors = std::collections::HashSet::new();
    fn fills(frame: &Frame, colors: &mut std::collections::HashSet<String>) {
        for (_, item) in frame.items() {
            match item {
                FrameItem::Group(g) => fills(&g.frame, colors),
                FrameItem::Text(t) => {
                    colors.insert(format!("{:?}", t.fill));
                }
                _ => {}
            }
        }
    }
    for page in compiled.document.pages() {
        fills(&page.frame, &mut colors);
    }
    assert!(colors.len() >= 4, "{colors:?}");
}

#[test]
fn source_and_preview_positions_map_both_ways() {
    let dir = Dir::new();
    let md = "# Başlık\n\nbirinci satır\n\nikinci $x^2$ satır\n\n- madde\n\n```\nkod\n```\n";
    let compiled = doc(dir.build(md));
    let view = compiled.markdown.clone().expect("eşleme");
    let main = dir.0.join("belge.md");
    let mut last_y = -1.0;
    for (needle, line) in [
        ("Başlık", 0),
        ("birinci", 2),
        ("ikinci", 4),
        ("madde", 6),
        ("kod", 9),
    ] {
        let byte = md.find(needle).expect("aranan");
        let pos = resolve_cursor(&compiled, &main, byte).expect("imleç eşlemesi");
        let y = pos.point.y.to_pt();
        assert!(y > last_y, "{needle}: {y} <= {last_y}");
        last_y = y;
        // Aynı yere tıklamak kaynak satırı verir.
        let click = PagedPosition {
            page: pos.page,
            point: Point::new(
                pos.point.x + typst::layout::Abs::pt(2.0),
                pos.point.y + typst::layout::Abs::pt(5.0),
            ),
        };
        match resolve_click(&compiled, &click) {
            Some(ClickAction::Source(t)) => {
                // Kod bloğunda eşleme blok başınadır.
                let want = if needle == "kod" { 8 } else { line };
                assert_eq!(t.line, want, "{needle}");
                assert_eq!(t.path, main.to_string_lossy());
            }
            other => panic!("{needle}: {other:?}"),
        }
    }
    assert_eq!(view.line_col(md.find("satır").expect("s")), (2, 8));
}

fn wait_output(
    h: &mut CompilerHandle,
    mut done: impl FnMut(&CompileOutput) -> bool,
) -> CompileOutput {
    let start = Instant::now();
    loop {
        if let Some(out) = h.try_recv_latest()
            && done(&out)
        {
            return out;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "zaman aşımı");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn newest_request_wins() {
    let dir = Dir::new();
    let main = dir.0.join("belge.md");
    let mut h = CompilerHandle::spawn_with(dir.world(), |world, waker| {
        Box::new(
            MarkdownFrontend::new(world, String::new(), Some(waker))
                .with_diagram_command("/yok", None),
        )
    });
    let mut last = 0;
    for i in 0..60 {
        last = h
            .submit_source(
                main.clone(),
                format!("sürüm {i}\n\n{}", "dolgu\n\n".repeat(50)),
            )
            .expect("gönder");
    }
    let mut previous = 0;
    let out = wait_output(&mut h, |o| {
        assert!(o.seq >= previous, "eski sonuç yeniden geldi");
        previous = o.seq;
        o.seq == last
    });
    let (text, _) = content(&doc(out));
    assert!(text.contains("sürüm 59"), "{text}");
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        h.try_recv_latest().is_none(),
        "sonrasında eski derleme gelmemeli"
    );
}

fn fake_mmdc(dir: &Dir, body: &str) -> String {
    let path = dir
        .0
        .join(format!("mmdc{}", SEQ.fetch_add(1, Ordering::Relaxed)));
    // $2 girdi, $4 çıktı.
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("betik");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("izin");
    path.to_string_lossy().into_owned()
}

const SVG: &str = r#"printf '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="red"/></svg>' > "$4""#;

#[test]
fn external_diagrams_are_async_cached_and_never_stale() {
    let dir = Dir::new();
    let main = dir.0.join("belge.md");
    let count = dir.0.join("sayi");
    // "yavas" içeren diyagram geç biter.
    let cmd = fake_mmdc(
        &dir,
        &format!(
            "echo x >> '{}'\ngrep -q yavas \"$2\" && sleep 1\n{SVG}",
            count.display()
        ),
    );
    let mut h = CompilerHandle::spawn_with(dir.world(), |world, waker| {
        Box::new(
            MarkdownFrontend::new(world, String::new(), None)
                .with_diagram_command(&cmd, Some(waker)),
        )
    });
    let md = |label: &str| format!("{label}\n\n```mermaid\ngraph TD\n a[{label}]\n```\n");
    let started = Instant::now();
    h.submit_source(main.clone(), md("yavas")).expect("gönder");
    let first = wait_output(&mut h, |o| {
        o.compiled
            .as_ref()
            .is_some_and(|d| content(d).0.contains("yavas"))
    });
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "mmdc beklenmemeli"
    );
    assert_eq!(
        content(&doc(first)).1,
        0,
        "çizim hazır değilken yerleşik çizim"
    );
    h.submit_source(main.clone(), md("hizli")).expect("gönder");
    let out = wait_output(&mut h, |o| {
        o.compiled.as_ref().is_some_and(|d| content(d).1 == 1)
    });
    assert!(content(&doc(out)).0.contains("hizli"));
    // Yavaş çizim bitince belge yine son metindir.
    std::thread::sleep(Duration::from_millis(1400));
    if let Some(out) = h.try_recv_latest() {
        assert!(content(&doc(out)).0.contains("hizli"));
    }
    h.submit_source(main, md("hizli") + "\nek\n")
        .expect("gönder");
    let out = wait_output(&mut h, |o| {
        o.compiled
            .as_ref()
            .is_some_and(|d| content(d).0.contains("ek"))
    });
    assert_eq!(content(&doc(out)).1, 1);
    assert_eq!(
        fs::read_to_string(&count).expect("sayaç").lines().count(),
        2,
        "aynı diyagram yeniden çizilmemeli"
    );
}

#[test]
fn failing_external_drawer_falls_back() {
    let dir = Dir::new();
    for body in ["exit 1", "printf 'svg degil' > \"$4\"", "true"] {
        let cmd = fake_mmdc(&dir, body);
        let mut world = dir.world();
        let mut f = MarkdownFrontend::new(&world, "```mermaid\ngraph TD\n a-->b\n```".into(), None)
            .with_diagram_command(&cmd, None);
        let out = f.compile(&mut world, Default::default(), 1);
        assert!(!out.warnings.is_empty(), "{body}");
        let (text, images) = content(&doc(out));
        assert_eq!(images, 0, "{body}");
        assert!(text.contains('a') && text.contains('b'), "{body}: {text}");
    }
    let out = dir.build("```mermaid\ngantt\n title x\n```");
    assert!(out.warnings[0].message.contains("gantt"));
    assert!(content(&doc(out)).0.contains("title x"));
}

#[test]
fn pdf_export_from_stdin_is_atomic() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let dir = Dir::new();
    // Diskte henüz olmayan, adı `-` ile başlayan ve tırnaklı belge.
    let md = dir.0.join("-'ış` belge.md");
    let pdf = dir.0.join("çıktı dosyası.pdf");
    let mut child = Command::new(env!("CARGO_BIN_EXE_nvgui-typst"))
        .args(["--markdown", "--stdin", "--pdf"])
        .arg(&pdf)
        .arg("--")
        .arg(&md)
        .stdin(Stdio::piped())
        .spawn()
        .expect("süreç");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all("# Kaydedilmemiş\n\n$x^2$".as_bytes())
        .expect("yaz");
    assert!(child.wait().expect("bekle").success());
    assert!(fs::read(&pdf).expect("pdf").starts_with(b"%PDF"));
    assert!(!md.exists());
    assert_eq!(
        fs::read_dir(&dir.0).expect("dizin").count(),
        1,
        "geçici dosya kalmamalı"
    );
}

#[test]
fn heading_named_like_internal_footnote_label_does_not_collide() {
    let dir = Dir::new();
    let md = "# nvgui-fn-0\n\n## nvgui:fn:0\n\nİlk[^a] ve ikinci[^a].\n\n[^a]: Dipnot metni.\n";
    let out = dir.build(md);
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    let (text, _) = content(&doc(out));
    assert!(squash(&text).contains(&squash("nvgui-fn-0")), "{text}");
    assert!(squash(&text).contains(&squash("Dipnot metni.")), "{text}");
}

#[test]
fn submit_source_through_symlink_updates_markdown() {
    let dir = Dir::new();
    let main = dir.0.join("belge.md");
    let link = dir.0.join("bag.md");
    fs::write(&main, "ilk metin").expect("dosya");
    std::os::unix::fs::symlink(&main, &link).expect("bağ");
    let mut h = CompilerHandle::spawn_with(dir.world(), |world, waker| {
        Box::new(
            MarkdownFrontend::new(world, "ilk metin".into(), Some(waker))
                .with_diagram_command("/yok", None),
        )
    });
    let seq = h
        .submit_source(link, "bağdan güncel".into())
        .expect("gönder");
    let out = wait_output(&mut h, |o| o.seq == seq);
    let (text, _) = content(&doc(out));
    assert!(squash(&text).contains(&squash("bağdan güncel")), "{text}");
    assert!(!text.contains("ilk metin"), "{text}");
}

/// Her tür öğeden bol bol içeren, birkaç ekran uzunluğunda belge.
fn long_document() -> String {
    (0..30)
        .map(|i| {
            format!(
                "## Başlık {i}\n\nBir **kalın** ve `kod` {i}, $\\frac{{a}}{{b}}$.\n\n> alıntı\n\n- [x] iş\n- [ ] iş\n\n\
                 ```rust\nfn f() {{}}\n```\n\n| a | b |\n|---|---|\n| {i} | 2 |\n\n---\n\n\
                 ```mermaid\ngraph LR\n a-->b\n```\n\n"
            )
        })
        .collect()
}

#[test]
fn preview_is_one_continuous_page_and_export_is_a4() {
    let dir = Dir::new();
    let md = long_document();
    let one = doc(dir.build(&md));
    assert_eq!(one.document.pages().len(), 1);
    let mut world = dir.world();
    let paged = doc(MarkdownFrontend::new(&world, md, None)
        .with_diagram_command("/yok/mmdc", None)
        .with_pages(true)
        .compile(&mut world, Default::default(), 1));
    let pages = paged.document.pages();
    assert!(pages.len() > 3, "{}", pages.len());
    assert!((pages[0].frame.height().to_mm() - 297.0).abs() < 0.01);
    assert_eq!(
        one.document.pages()[0].frame.width(),
        pages[0].frame.width()
    );
    // Dipnot ve metin iki düzende de aynıdır.
    assert_eq!(squash(&content(&one).0), squash(&content(&paged).0));
}

/// Şeritler ve görünmeyenlerin elenmesi görüntüyü değiştirmemeli.
#[test]
fn strips_match_a_whole_page_render() {
    let dir = Dir::new();
    let compiled = doc(dir.build(&long_document()));
    let (w, h) = (400, 700);
    let layout = DocLayout::compute(&compiled.document, w, 1.0);
    let total = layout.content_size.height;
    assert!(total > FULL_PAGE_MAX_DIM * 2, "belge kısa: {total}");
    let whole = typst_render::render(
        &compiled.document.pages()[0],
        &typst_render::RenderOptions {
            pixel_per_pt: typst::utils::Scalar::new(f64::from(layout.scale)),
            render_bleed: false,
        },
    );
    let row = w as usize * 4;
    let mut cache = PageCache::default();
    let mut buf = vec![0u8; row * h as usize];
    for top in [0, 1, 300, 511, 512, 1000, 1777, total / 2, total - h] {
        cache.render_viewport(
            &compiled.document,
            &compiled.page_hashes,
            &layout,
            0.0,
            top as f32,
            w,
            h,
            &mut buf,
            w * 4,
        );
        let at = top as usize * row;
        let expected = &whole.data()[at..at + buf.len()];
        // Kenar yumuşatma kayan noktada en çok birkaç birim oynayabilir.
        let worst = buf
            .iter()
            .zip(expected)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(worst <= 8, "y={top}: fark {worst}");
    }
    // Bir adım kaydırmak yeni şerit gerektirmiyorsa hiçbir şey çizilmez.
    let before = cache.rasterized_count();
    cache.render_viewport(
        &compiled.document,
        &compiled.page_hashes,
        &layout,
        0.0,
        10.0,
        w,
        h,
        &mut buf,
        w * 4,
    );
    assert_eq!(cache.rasterized_count(), before);
}
