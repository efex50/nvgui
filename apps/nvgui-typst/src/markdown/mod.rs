//! Markdown'ı Typst kaynağına çevirir ve iki metin arasındaki bayt eşlemesini tutar.
//!
//! Güvenlik: kullanıcı metni Typst'e yalnızca dize sabiti (`#"..."`) olarak geçer;
//! yapı tamamen burada yazılan işlev çağrılarıyla kurulur. Böylece Markdown'dan
//! Typst kodu çalıştırılamaz ve metin aynen görünür. Resimler yalnızca kök dizin
//! içindeki yerel dosyalardır; ağ yoktur.

pub mod frontend;
pub mod latex;
pub mod mermaid;

use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, LinkType, Options, Parser, Tag,
};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Daha derin iç içe yapı düz metin gösterilir; Typst yerleşim sınırı aşılmaz.
const MAX_DEPTH: usize = 12;
const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

const PREAMBLE: &str = r##"#set text(size: 10.5pt)
#show raw.where(block: true): it => block(fill: luma(243), inset: 8pt, radius: 3pt, width: 100%, it)
#show quote.where(block: true): it => block(stroke: (left: 2.5pt + luma(180)), inset: (left: 10pt, y: 2pt), width: 100%, it.body)
#show link: set text(fill: rgb("#1450b4"))
#set table(stroke: 0.5pt + luma(150), inset: 5pt)
#let task(done) = box(width: 0.75em, height: 0.75em, baseline: 0.05em, stroke: 0.7pt, fill: if done { rgb("#2a6fdb") } else { none }, if done { place(line(start: (0.12em, 0.38em), end: (0.3em, 0.57em), stroke: 1pt + white)) + place(line(start: (0.3em, 0.57em), end: (0.62em, 0.18em), stroke: 1pt + white)) })
"##;

/// Belge başlığı. `paged` değilse tek ve kesintisiz bir sayfa; genişlik yine A4'tür.
fn preamble(paged: bool) -> String {
    let height = if paged { "297mm" } else { "auto" };
    format!("#set page(width: 210mm, height: {height}, margin: 18mm)\n{PREAMBLE}")
}

/// Typst dize sabiti; her karakter aynen görünür.
pub fn typst_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => {}
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    /// 0 tabanlı Markdown satırı.
    pub line: usize,
    pub message: String,
}

/// Derleme hatası verebilecek parça; hata alırsa anahtarıyla devre dışı bırakılır.
#[derive(Debug, Clone)]
pub struct Fragment {
    /// Typst kaynağındaki aralık; tek başına da derlenebilen bir ifadedir.
    pub typst: Range<usize>,
    pub key: u64,
    pub line: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Converted {
    pub typst: String,
    /// (Typst aralığı, Markdown aralığı)
    pub segments: Vec<(Range<usize>, Range<usize>)>,
    pub fragments: Vec<Fragment>,
    pub warnings: Vec<Warning>,
    /// Dış çiziciye gönderilebilecek diyagramlar: (anahtar, kaynak).
    pub diagrams: Vec<(u64, String)>,
}

impl Converted {
    /// Typst bayt konumunun Markdown karşılığı: onu içeren en dar parça.
    pub fn md_offset(&self, typst: usize) -> Option<usize> {
        md_offset(&self.segments, typst)
    }
}

pub fn md_offset(segments: &[(Range<usize>, Range<usize>)], typst: usize) -> Option<usize> {
    segments
        .iter()
        .filter(|(t, _)| t.start <= typst && typst < t.end)
        .min_by_key(|(t, _)| t.len())
        .map(|(_, m)| m.start)
}

pub struct Settings<'a> {
    /// Göreli resim yollarının tabanı (belgenin dizini).
    pub base: &'a Path,
    /// Okunabilecek dosyaların kök dizini (kanonik).
    pub root: &'a Path,
    /// Derlenemeyen parçalar: anahtar -> neden.
    pub disabled: &'a HashMap<u64, String>,
    /// A4 sayfalara bölünsün mü (dışa aktarma).
    pub paged: bool,
    /// Dış çizicinin hazır SVG'si.
    pub diagram: &'a dyn Fn(u64) -> Option<String>,
}

/// Parçayı tek başına denemek için belge başlığıyla birlikte.
pub fn probe_document(code: &str) -> String {
    format!("{}{code}", preamble(true))
}

pub fn fragment_key(kind: &str, source: &str) -> u64 {
    let mut h = DefaultHasher::new();
    kind.hash(&mut h);
    source.hash(&mut h);
    h.finish()
}

struct Node<'a> {
    event: Event<'a>,
    range: Range<usize>,
    children: Vec<Node<'a>>,
}

fn parse(md: &str) -> Vec<Node<'_>> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH
        | Options::ENABLE_GFM
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut stack: Vec<Node<'_>> = Vec::new();
    let mut top = Vec::new();
    let mut skipped = 0usize;
    for (event, range) in Parser::new_ext(md, options).into_offset_iter() {
        let node = Node {
            event,
            range,
            children: Vec::new(),
        };
        match node.event {
            // Çok derin ağaç (binlerce `>`) yığını taşırmasın.
            Event::Start(_) if stack.len() > MAX_DEPTH + 4 => skipped += 1,
            Event::Start(_) => stack.push(node),
            Event::End(_) if skipped > 0 => skipped -= 1,
            Event::End(_) => {
                if let Some(done) = stack.pop() {
                    match stack.last_mut() {
                        Some(parent) => parent.children.push(done),
                        None => top.push(done),
                    }
                }
            }
            _ if skipped > 0 => {}
            _ => match stack.last_mut() {
                Some(parent) => parent.children.push(node),
                None => top.push(node),
            },
        }
    }
    top
}

fn plain_text(nodes: &[Node<'_>], out: &mut String) {
    for n in nodes {
        match &n.event {
            Event::Text(t) | Event::Code(t) | Event::InlineMath(t) => out.push_str(t),
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            _ => plain_text(&n.children, out),
        }
    }
}

fn slug(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

struct Emitter<'a, 'n> {
    md: &'a str,
    settings: &'a Settings<'a>,
    line_starts: Vec<usize>,
    out: Converted,
    footnotes: HashMap<String, &'n Node<'a>>,
    /// Yazılmış dipnotlar: ad -> sıra numarası.
    footnote_ids: HashMap<String, usize>,
    /// Başlık düğümünün başlangıcı -> etiket.
    headings: HashMap<usize, String>,
    anchors: HashSet<String>,
}

fn collect<'a, 'n>(
    nodes: &'n [Node<'a>],
    footnotes: &mut HashMap<String, &'n Node<'a>>,
    headings: &mut HashMap<usize, String>,
    anchors: &mut HashSet<String>,
) {
    for n in nodes {
        match &n.event {
            Event::Start(Tag::FootnoteDefinition(name)) => {
                footnotes.entry(name.to_string()).or_insert(n);
            }
            Event::Start(Tag::Heading { .. }) => {
                let mut text = String::new();
                plain_text(&n.children, &mut text);
                let base = slug(&text);
                if !base.is_empty() {
                    let mut name = base.clone();
                    let mut i = 1;
                    while !anchors.insert(name.clone()) {
                        name = format!("{base}-{i}");
                        i += 1;
                    }
                    headings.insert(n.range.start, name);
                }
            }
            _ => {}
        }
        collect(&n.children, footnotes, headings, anchors);
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(hex) = b.get(i + 1..i + 3)
            && let Ok(hex) = std::str::from_utf8(hex)
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

impl<'a, 'n> Emitter<'a, 'n> {
    fn line_of(&self, byte: usize) -> usize {
        self.line_starts
            .partition_point(|&s| s <= byte)
            .saturating_sub(1)
    }

    fn warn(&mut self, range: &Range<usize>, message: String) {
        let line = self.line_of(range.start);
        self.out.warnings.push(Warning { line, message });
    }

    fn push(&mut self, s: &str) {
        self.out.typst.push_str(s);
    }

    /// `write` ile üretilen Typst aralığını Markdown aralığına bağlar.
    fn mapped(&mut self, md: &Range<usize>, write: impl FnOnce(&mut Self)) -> Range<usize> {
        let start = self.out.typst.len();
        write(self);
        let typst = start..self.out.typst.len();
        self.out.segments.push((typst.clone(), md.clone()));
        typst
    }

    fn text(&mut self, md: &Range<usize>, s: &str) {
        let lit = typst_str(s);
        self.mapped(md, |e| {
            e.push("#");
            e.push(&lit);
            e.push(";");
        });
    }

    fn raw(&mut self, md: &Range<usize>, text: &str, block: bool, lang: Option<&str>) {
        let mut call = format!("#raw({}", typst_str(text));
        if block {
            call.push_str(", block: true");
        }
        if let Some(lang) = lang.filter(|l| !l.is_empty()) {
            call.push_str(", lang: ");
            call.push_str(&typst_str(lang));
        }
        call.push_str(");");
        self.mapped(md, |e| e.push(&call));
    }

    fn fragment(&mut self, md: &Range<usize>, key: u64, code: &str) {
        let typst = self.mapped(md, |e| e.push(code));
        let line = self.line_of(md.start);
        self.out.fragments.push(Fragment { typst, key, line });
    }

    fn children(&mut self, node: &'n Node<'a>, depth: usize) {
        for child in &node.children {
            self.node(child, depth + 1);
        }
    }

    /// `#ad(args)[çocuklar];`
    fn call(&mut self, head: &str, node: &'n Node<'a>, depth: usize) {
        self.mapped(&node.range, |e| {
            e.push("#");
            e.push(head);
            e.push("[");
            e.children(node, depth);
            e.push("];");
        });
    }

    fn math(&mut self, md: &Range<usize>, tex: &str, display: bool) {
        let kind = if display { "math-block" } else { "math" };
        let key = fragment_key(kind, tex);
        let result = match self.settings.disabled.get(&key) {
            Some(reason) => Err(reason.clone()),
            None => latex::convert(tex),
        };
        match result {
            Ok(code) => {
                // Sondaki `\` kapanış `$` işaretini kaçışlamasın.
                let tail = if code.ends_with('\\') { " \"\"" } else { "" };
                let code = if display {
                    format!("$ {code}{tail} $")
                } else {
                    format!("${code}{tail}$")
                };
                self.fragment(md, key, &code);
            }
            Err(reason) => {
                let fence = if display { "$$" } else { "$" };
                self.raw(md, &format!("{fence}{tex}{fence}"), display, None);
                self.warn(md, format!("formül çevrilemedi: {reason}"));
            }
        }
    }

    fn image_path(&self, url: &str) -> Result<String, String> {
        let lower = url.to_ascii_lowercase();
        if lower.contains("://") || lower.starts_with("data:") || lower.starts_with("mailto:") {
            return Err("uzak resimler indirilmez".into());
        }
        let decoded = percent_decode(url);
        let mut path: PathBuf = self.settings.base.join(&decoded);
        if !path.exists() {
            path = self.settings.base.join(url);
        }
        let path = std::fs::canonicalize(&path).map_err(|_| "dosya bulunamadı".to_owned())?;
        let rel = path
            .strip_prefix(self.settings.root)
            .map_err(|_| "belge dizininin dışında".to_owned())?;
        let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("dosya değil".into());
        }
        if meta.len() > MAX_IMAGE_BYTES {
            return Err("dosya çok büyük".into());
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg"
        ) {
            return Err("desteklenmeyen resim türü".into());
        }
        rel.to_str()
            .map(|r| format!("/{r}"))
            .ok_or_else(|| "yol UTF-8 değil".into())
    }

    fn image(&mut self, node: &'n Node<'a>, url: &str) {
        let md = &node.range;
        // Dosya içeriği değişince yeniden denensin.
        let stamp = std::fs::metadata(self.settings.base.join(percent_decode(url)))
            .ok()
            .and_then(|m| Some((m.len(), m.modified().ok()?)));
        let key = fragment_key("image", &format!("{url} {stamp:?}"));
        let result = match self.settings.disabled.get(&key) {
            Some(reason) => Err(reason.clone()),
            None => self.image_path(url),
        };
        match result {
            Ok(path) => {
                let code = format!("#box(image({}));", typst_str(&path));
                self.fragment(md, key, &code);
            }
            Err(reason) => {
                let mut alt = String::new();
                plain_text(&node.children, &mut alt);
                let label = format!(
                    "[resim: {} — {reason}]",
                    if alt.is_empty() { url } else { &alt }
                );
                let code = format!(
                    "#box(stroke: 0.6pt + luma(150), inset: (x: 4pt), outset: (y: 2pt), {});",
                    typst_str(&label)
                );
                self.mapped(md, |e| e.push(&code));
                self.warn(md, format!("resim gösterilemedi ({url}): {reason}"));
            }
        }
    }

    fn code_block(&mut self, node: &'n Node<'a>, info: &str) {
        let md = node.range.clone();
        let mut code = String::new();
        plain_text(&node.children, &mut code);
        let code = code.strip_suffix('\n').unwrap_or(&code);
        let lang = info
            .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
            .next()
            .unwrap_or_default();
        if lang != "mermaid" {
            self.raw(&md, code, true, Some(lang));
            self.push("\n");
            return;
        }
        let key = fragment_key("mermaid", code);
        self.out.diagrams.push((key, code.to_owned()));
        let svg_key = fragment_key("mermaid-svg", code);
        let svg = (self.settings.diagram)(key);
        if svg.is_some() && self.settings.disabled.contains_key(&svg_key) {
            self.warn(&md, "mmdc çıktısı kullanılamadı; yerleşik çizim".into());
        }
        if let Some(svg) = svg
            && !self.settings.disabled.contains_key(&svg_key)
        {
            let call = format!(
                "#align(center, image(bytes({}), format: \"svg\"));",
                typst_str(&svg)
            );
            self.fragment(&md, svg_key, &call);
            self.push("\n");
            return;
        }
        let drawn = match self.settings.disabled.get(&key) {
            Some(reason) => Err(reason.clone()),
            None => mermaid::draw(code),
        };
        match drawn {
            Ok(call) => self.fragment(&md, key, &call),
            Err(reason) => {
                self.raw(&md, code, true, None);
                self.push("#text(size: 8pt, fill: luma(100), ");
                self.push(&typst_str(&format!("mermaid: {reason}")));
                self.push(");");
                self.warn(&md, format!("mermaid: {reason}"));
            }
        }
        self.push("\n");
    }

    fn metadata(&mut self, node: &'n Node<'a>) {
        let md = node.range.clone();
        let mut text = String::new();
        plain_text(&node.children, &mut text);
        let mut rest = String::new();
        let mut known: HashMap<&str, &str> = HashMap::new();
        for line in text.lines() {
            match line.split_once(':') {
                Some((k @ ("title" | "author" | "date"), v)) if !v.trim().is_empty() => {
                    known.insert(k, v.trim().trim_matches(['"', '\'']));
                }
                _ => {
                    rest.push_str(line);
                    rest.push('\n');
                }
            }
        }
        for (key, style) in [
            ("title", "size: 17pt, weight: \"bold\""),
            ("author", "size: 11pt"),
            ("date", "size: 9pt, fill: luma(90)"),
        ] {
            if let Some(v) = known.get(key) {
                let call = format!("#align(center, text({style}, {}));\n", typst_str(v));
                self.mapped(&md, |e| e.push(&call));
            }
        }
        if !rest.trim().is_empty() {
            self.raw(&md, rest.trim_end(), true, Some("yaml"));
            self.push("\n");
        }
    }

    fn footnote(&mut self, md: &Range<usize>, name: &str, depth: usize) {
        if let Some(id) = self.footnote_ids.get(name).copied() {
            let call = format!("#footnote(label(\"nvgui:fn:{id}\"));");
            self.mapped(md, |e| e.push(&call));
            return;
        }
        let Some(def) = self.footnotes.get(name).copied() else {
            self.text(md, &format!("[^{name}]"));
            return;
        };
        let id = self.footnote_ids.len();
        self.footnote_ids.insert(name.to_owned(), id);
        self.push("#footnote[");
        self.children(def, depth);
        self.push("];");
        self.push(&format!("#label(\"nvgui:fn:{id}\");"));
    }

    fn list(&mut self, node: &'n Node<'a>, start: Option<u64>, depth: usize) {
        let tight = !node.children.iter().any(|item| {
            item.children
                .iter()
                .any(|c| matches!(c.event, Event::Start(Tag::Paragraph)))
        });
        self.mapped(&node.range, |e| {
            match start {
                Some(n) => e.push(&format!(
                    "#enum(start: {}, tight: {tight}",
                    n.min(1_000_000)
                )),
                None => e.push(&format!("#list(tight: {tight}")),
            }
            for item in &node.children {
                e.push(", [");
                e.mapped(&item.range, |e| e.children(item, depth + 1));
                e.push("]");
            }
            e.push(");\n");
        });
    }

    fn table(&mut self, node: &'n Node<'a>, aligns: &[Alignment], depth: usize) {
        let columns = aligns.len().max(1);
        let align = aligns
            .iter()
            .map(|a| match a {
                Alignment::None | Alignment::Left => "left",
                Alignment::Center => "center",
                Alignment::Right => "right",
            })
            .collect::<Vec<_>>()
            .join(", ");
        self.mapped(&node.range, |e| {
            e.push(&format!("#table(columns: {columns}, align: ({align},)"));
            for row in &node.children {
                let head = matches!(row.event, Event::Start(Tag::TableHead));
                if head {
                    e.push(", table.header(");
                }
                for (i, cell) in row.children.iter().enumerate() {
                    if !head || i > 0 {
                        e.push(", ");
                    }
                    e.push("[");
                    e.mapped(&cell.range, |e| {
                        if head {
                            e.push("#strong[");
                            e.children(cell, depth + 1);
                            e.push("];");
                        } else {
                            e.children(cell, depth + 1);
                        }
                    });
                    e.push("]");
                }
                if head {
                    e.push(")");
                }
            }
            e.push(");\n");
        });
    }

    fn node(&mut self, node: &'n Node<'a>, depth: usize) {
        let md = node.range.clone();
        if depth > MAX_DEPTH {
            let slice = self.md.get(md.clone()).unwrap_or_default();
            self.raw(&md, slice.trim_end(), false, None);
            return;
        }
        match &node.event {
            Event::Text(t) => self.text(&md, t),
            Event::Code(t) => self.raw(&md, t, false, None),
            Event::InlineMath(t) => self.math(&md, t, false),
            Event::DisplayMath(t) => self.math(&md, t, true),
            Event::SoftBreak => self.text(&md, " "),
            Event::HardBreak => self.push("#linebreak();"),
            Event::Rule => {
                self.mapped(&md, |e| {
                    e.push("#line(length: 100%, stroke: 0.5pt + luma(150));\n");
                });
            }
            Event::TaskListMarker(done) => {
                let call = format!("#task({done});#\" \";");
                self.mapped(&md, |e| e.push(&call));
            }
            Event::FootnoteReference(name) => self.footnote(&md, name, depth),
            Event::InlineHtml(html) => {
                let tag = html.to_ascii_lowercase().replace([' ', '/'], "");
                if tag == "<br>" {
                    self.push("#linebreak();");
                } else if !html.starts_with("<!--") {
                    self.raw(&md, html, false, None);
                }
            }
            Event::Html(html) => self.text(&md, html),
            Event::End(_) => {}
            Event::Start(tag) => self.start(node, tag, depth),
        }
    }

    fn start(&mut self, node: &'n Node<'a>, tag: &Tag<'a>, depth: usize) {
        match tag {
            // `par` blok öğeleri (denklem, kod) içeremez; sınır `parbreak` ile çizilir.
            Tag::Paragraph => {
                self.mapped(&node.range, |e| {
                    e.children(node, depth);
                    e.push("#parbreak();\n");
                });
            }
            Tag::Heading { level, .. } => {
                self.call(&format!("heading(level: {})", *level as u8), node, depth);
                if let Some(name) = self.headings.get(&node.range.start) {
                    let label = format!("#label({});", typst_str(name));
                    self.push(&label);
                }
                self.push("\n\n");
            }
            Tag::BlockQuote(kind) => {
                self.mapped(&node.range, |e| {
                    e.push("#quote(block: true)[");
                    if let Some(kind) = kind {
                        let title = match kind {
                            BlockQuoteKind::Note => "Not",
                            BlockQuoteKind::Tip => "İpucu",
                            BlockQuoteKind::Important => "Önemli",
                            BlockQuoteKind::Warning => "Uyarı",
                            BlockQuoteKind::Caution => "Dikkat",
                        };
                        e.push(&format!("#strong({});#parbreak();", typst_str(title)));
                    }
                    e.children(node, depth);
                    e.push("];\n");
                });
            }
            Tag::CodeBlock(kind) => {
                let info = match kind {
                    CodeBlockKind::Fenced(info) => info.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code_block(node, &info);
            }
            Tag::HtmlBlock => {
                let mut html = String::new();
                for c in &node.children {
                    if let Event::Html(t) | Event::Text(t) = &c.event {
                        html.push_str(t);
                    }
                }
                let trimmed = html.trim();
                let comment = trimmed.starts_with("<!--") && trimmed.ends_with("-->");
                if !(comment || trimmed.is_empty()) {
                    self.raw(&node.range, html.trim_end(), true, Some("html"));
                    self.push("\n");
                }
            }
            Tag::List(start) => self.list(node, *start, depth),
            Tag::Table(aligns) => self.table(node, aligns, depth),
            Tag::Emphasis => self.call("emph", node, depth),
            Tag::Strong => self.call("strong", node, depth),
            Tag::Strikethrough => self.call("strike", node, depth),
            Tag::Superscript => self.call("super", node, depth),
            Tag::Subscript => self.call("sub", node, depth),
            Tag::Link {
                link_type,
                dest_url,
                ..
            } => {
                let url = if *link_type == LinkType::Email {
                    format!("mailto:{dest_url}")
                } else {
                    dest_url.to_string()
                };
                let head = match url.strip_prefix('#') {
                    Some(anchor) => {
                        let anchor = percent_decode(anchor).to_lowercase();
                        self.anchors
                            .contains(&anchor)
                            .then(|| format!("link(label({}))", typst_str(&anchor)))
                    }
                    None => {
                        (!url.is_empty() && url.len() < 2000 && !url.chars().any(char::is_control))
                            .then(|| format!("link({})", typst_str(&url)))
                    }
                };
                match head {
                    Some(head) => self.call(&head, node, depth),
                    None => self.children(node, depth),
                }
            }
            Tag::Image { dest_url, .. } => self.image(node, dest_url),
            // Başvurulduğu yerde yazılır.
            Tag::FootnoteDefinition(_) => {}
            Tag::MetadataBlock(_) => self.metadata(node),
            Tag::Item
            | Tag::TableHead
            | Tag::TableRow
            | Tag::TableCell
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition => self.children(node, depth),
        }
    }
}

pub fn convert(md: &str, settings: &Settings<'_>) -> Converted {
    let tree = parse(md);
    let mut footnotes = HashMap::new();
    let mut headings = HashMap::new();
    let mut anchors = HashSet::new();
    collect(&tree, &mut footnotes, &mut headings, &mut anchors);
    let mut e = Emitter {
        md,
        settings,
        line_starts: std::iter::once(0)
            .chain(md.match_indices('\n').map(|(i, _)| i + 1))
            .collect(),
        out: Converted {
            typst: preamble(settings.paged),
            ..Converted::default()
        },
        footnotes,
        footnote_ids: HashMap::new(),
        headings,
        anchors,
    };
    for node in &tree {
        e.node(node, 0);
    }
    // Başvurulmayan dipnotlar da kaybolmasın.
    let mut unused: Vec<(&String, &&Node<'_>)> = e
        .footnotes
        .iter()
        .filter(|(name, _)| !e.footnote_ids.contains_key(*name))
        .collect();
    unused.sort_by_key(|(_, n)| n.range.start);
    let unused: Vec<(String, &Node<'_>)> =
        unused.into_iter().map(|(k, v)| (k.clone(), *v)).collect();
    for (name, def) in unused {
        e.text(&def.range, &format!("[^{name}]: "));
        e.children(def, 0);
    }
    e.out
}

/// Son çare: kaynak olduğu gibi gösterilir.
pub fn convert_plain(md: &str, paged: bool) -> Converted {
    let mut typst = preamble(paged);
    let start = typst.len();
    let _ = write!(typst, "#raw({}, block: true);", typst_str(md));
    let end = typst.len();
    Converted {
        typst,
        segments: vec![(start..end, 0..md.len())],
        ..Converted::default()
    }
}
