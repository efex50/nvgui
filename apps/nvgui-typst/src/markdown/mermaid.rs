//! `mmdc` yokken kullanılan yerleşik basit Mermaid çizici: akış ve sıra diyagramları.
//! Çıktı Typst çizim komutlarıdır; kullanıcı metni yalnızca dize sabiti olarak geçer.

use super::typst_str;
use std::fmt::Write as _;

const MAX_NODES: usize = 200;
const MAX_EDGES: usize = 400;
const MAX_SOURCE: usize = 32 * 1024;
const MAX_LABEL: usize = 512;
const CHAR_W: f32 = 5.0;
const LINE_H: f32 = 12.0;
const FONT: f32 = 9.0;
/// A4 sayfasının kenar boşlukları düşülmüş alanı (pt).
const MAX_W: f32 = 488.0;
const MAX_H: f32 = 720.0;

/// Çizilebiliyorsa Typst kodu, değilse kullanıcıya gösterilecek neden.
pub fn draw(source: &str) -> Result<String, String> {
    if source.len() > MAX_SOURCE {
        return Err("diyagram çok büyük".into());
    }
    let lines = statements(source);
    let Some(first) = lines.first() else {
        return Err("boş diyagram".into());
    };
    let mut words = first.split_whitespace();
    let kind = words.next().unwrap_or_default();
    match kind {
        "graph" | "flowchart" => flowchart(words.next().unwrap_or("TD"), &lines[1..]),
        "sequenceDiagram" => sequence(&lines[1..]),
        other => Err(format!(
            "yerleşik çizici '{other}' türünü desteklemiyor (mmdc kurulursa çizilir)"
        )),
    }
}

fn statements(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut front = false;
    for (i, line) in source.lines().enumerate() {
        let t = line.trim();
        if t == "---" && (i == 0 || front) {
            front = !front;
            continue;
        }
        if front || t.is_empty() || t.starts_with("%%") {
            continue;
        }
        // `;` deyim ayırıcıdır ama köşeli ayraç, tırnak ve ileti metni içindekiler değil.
        let message = t.contains("->") && t.contains(':') && !t.contains(":::");
        let mut depth = 0i32;
        let mut quote = false;
        let mut cur = String::new();
        for c in t.chars() {
            match c {
                '"' => quote = !quote,
                '[' | '(' | '{' if !quote => depth += 1,
                ']' | ')' | '}' if !quote => depth -= 1,
                ';' if !quote && depth <= 0 && !message => {
                    out.push(std::mem::take(&mut cur));
                    continue;
                }
                _ => {}
            }
            cur.push(c);
        }
        out.push(cur);
    }
    out.iter()
        .map(|s| s.trim().trim_end_matches(';').trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

fn clean_label(raw: &str) -> String {
    let t = raw.trim();
    let t = t
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(t);
    t.replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n")
}

fn check_label(label: &str) -> Result<(), String> {
    if label.len() > MAX_LABEL {
        return Err("etiket çok uzun".into());
    }
    Ok(())
}

fn text_size(label: &str) -> (f32, f32) {
    let width = label.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    let rows = label.lines().count().max(1);
    (width as f32 * CHAR_W, rows as f32 * LINE_H)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Shape {
    Rect,
    Round,
    Stadium,
    Circle,
    Diamond,
    Hexagon,
    Database,
    Sub,
}

#[derive(Debug)]
struct Node {
    id: String,
    label: String,
    shape: Shape,
}

#[derive(Debug)]
struct Edge {
    from: usize,
    to: usize,
    label: String,
    dashed: bool,
    thick: bool,
    arrow: bool,
    back_arrow: bool,
}

#[derive(Default)]
struct Graph {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

struct Cursor<'a> {
    rest: &'a str,
}

impl Cursor<'_> {
    fn ws(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn eat(&mut self, pat: &str) -> bool {
        match self.rest.strip_prefix(pat) {
            Some(r) => {
                self.rest = r;
                true
            }
            None => false,
        }
    }

    fn node(&mut self, g: &mut Graph) -> Result<usize, String> {
        self.ws();
        let mut end = 0;
        for (i, c) in self.rest.char_indices() {
            let next_is_word = self.rest[i + c.len_utf8()..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric);
            // `a-b` kimliktir, `a-->` ya da `a-.->` bağlantıdır.
            if c.is_alphanumeric() || c == '_' || ((c == '-' || c == '.') && i > 0 && next_is_word)
            {
                end = i + c.len_utf8();
            } else {
                break;
            }
        }
        if end == 0 {
            return Err(format!("çözümlenemeyen satır: {}", self.rest));
        }
        let id = self.rest[..end].to_owned();
        check_label(&id)?;
        self.rest = &self.rest[end..];

        const SHAPES: &[(&str, &[&str], Shape)] = &[
            ("((", &["))"], Shape::Circle),
            ("([", &["])"], Shape::Stadium),
            ("[[", &["]]"], Shape::Sub),
            ("[(", &[")]"], Shape::Database),
            ("{{", &["}}"], Shape::Hexagon),
            ("[", &["]"], Shape::Rect),
            ("(", &[")"], Shape::Round),
            ("{", &["}"], Shape::Diamond),
            (">", &["]"], Shape::Rect),
        ];
        let mut found = None;
        for (open, closes, shape) in SHAPES {
            if self.eat(open) {
                let start = self.rest.len() - self.rest.trim_start().len();
                let search = if self.rest[start..].starts_with('"') {
                    self.rest[start + 1..]
                        .find('"')
                        .map_or(0, |i| start + 1 + i + 1)
                } else {
                    0
                };
                let (at, len) = closes
                    .iter()
                    .filter_map(|c| self.rest[search..].find(c).map(|i| (search + i, c.len())))
                    .min()
                    .ok_or_else(|| format!("kapanmayan düğüm: {id}"))?;
                let label = clean_label(&self.rest[..at]);
                check_label(&label)?;
                found = Some((label, *shape));
                self.rest = &self.rest[at + len..];
                break;
            }
        }
        if self.eat(":::") {
            let n = self
                .rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
                .unwrap_or(self.rest.len());
            self.rest = &self.rest[n..];
        }
        let idx = match g.nodes.iter().position(|n| n.id == id) {
            Some(i) => i,
            None => {
                if g.nodes.len() >= MAX_NODES {
                    return Err("diyagram çok büyük".into());
                }
                g.nodes.push(Node {
                    id: id.clone(),
                    label: id,
                    shape: Shape::Rect,
                });
                g.nodes.len() - 1
            }
        };
        if let Some((label, shape)) = found {
            g.nodes[idx].label = label;
            g.nodes[idx].shape = shape;
        }
        Ok(idx)
    }

    fn group(&mut self, g: &mut Graph) -> Result<Vec<usize>, String> {
        let mut out = vec![self.node(g)?];
        loop {
            self.ws();
            if !self.eat("&") {
                return Ok(out);
            }
            out.push(self.node(g)?);
        }
    }

    fn link(&mut self) -> Result<Edge, String> {
        self.ws();
        let back_arrow = self.eat("<");
        let run_len = self
            .rest
            .find(|c| !matches!(c, '-' | '=' | '.'))
            .unwrap_or(self.rest.len());
        let mut run = self.rest[..run_len].to_owned();
        if run.len() < 2 {
            return Err(format!("çözümlenemeyen bağlantı: {}", self.rest));
        }
        self.rest = &self.rest[run_len..];
        let head = |rest: &str| {
            let mut it = rest.chars();
            match it.next() {
                Some('>') => Some(true),
                Some('x' | 'o') if matches!(it.next(), Some(' ' | '|') | None) => Some(false),
                _ => None,
            }
        };
        let mut arrow = false;
        let mut label = String::new();
        if let Some(a) = head(self.rest) {
            arrow = a;
            self.rest = &self.rest[1..];
        } else if matches!(run.as_str(), "--" | "==" | "-.") {
            // `-- metin -->` biçimi.
            let close = match run.as_str() {
                "--" => "--",
                "==" => "==",
                _ => ".-",
            };
            let at = self
                .rest
                .find(close)
                .ok_or_else(|| "kapanmayan bağlantı etiketi".to_owned())?;
            label = clean_label(&self.rest[..at]);
            check_label(&label)?;
            self.rest = &self.rest[at..];
            let n = self
                .rest
                .find(|c| !matches!(c, '-' | '=' | '.'))
                .unwrap_or(self.rest.len());
            run.push_str(&self.rest[..n]);
            self.rest = &self.rest[n..];
            if let Some(a) = head(self.rest) {
                arrow = a;
                self.rest = &self.rest[1..];
            }
        }
        self.ws();
        if self.eat("|") {
            let at = self
                .rest
                .find('|')
                .ok_or_else(|| "kapanmayan bağlantı etiketi".to_owned())?;
            label = clean_label(&self.rest[..at]);
            check_label(&label)?;
            self.rest = &self.rest[at + 1..];
        }
        Ok(Edge {
            from: 0,
            to: 0,
            label,
            dashed: run.contains('.'),
            thick: run.contains('='),
            arrow,
            back_arrow,
        })
    }
}

fn parse_flow(lines: &[String]) -> Result<Graph, String> {
    let mut g = Graph::default();
    for line in lines {
        let first = line.split_whitespace().next().unwrap_or_default();
        if matches!(
            first,
            "subgraph"
                | "end"
                | "classDef"
                | "class"
                | "style"
                | "linkStyle"
                | "click"
                | "direction"
        ) {
            continue;
        }
        let mut c = Cursor { rest: line };
        let mut left = c.group(&mut g)?;
        loop {
            c.ws();
            if c.rest.is_empty() {
                break;
            }
            let link = c.link()?;
            let right = c.group(&mut g)?;
            for &from in &left {
                for &to in &right {
                    if g.edges.len() >= MAX_EDGES {
                        return Err("diyagram çok büyük".into());
                    }
                    g.edges.push(Edge {
                        from,
                        to,
                        label: link.label.clone(),
                        ..link
                    });
                }
            }
            left = right;
        }
    }
    if g.nodes.is_empty() {
        return Err("düğüm yok".into());
    }
    Ok(g)
}

fn node_size(n: &Node) -> (f32, f32) {
    let (tw, th) = text_size(&n.label);
    let (w, h) = ((tw + 18.0).max(40.0), th + 14.0);
    match n.shape {
        Shape::Diamond => (w * 1.35 + 10.0, h * 1.6),
        Shape::Circle => (w.max(h), w.max(h)),
        Shape::Hexagon => (w + 20.0, h),
        _ => (w, h),
    }
}

/// Döngüleri kıran en uzun yol katmanlaması.
fn ranks(g: &Graph) -> Vec<usize> {
    let n = g.nodes.len();
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); n];
    for e in &g.edges {
        if e.from != e.to {
            out[e.from].push(e.to);
        }
    }
    // Yinelemeli DFS: geri kenarlar atlanır, sonuç ters topolojik sıradır.
    let mut state = vec![0u8; n];
    let mut order = Vec::with_capacity(n);
    let mut dag: Vec<Vec<usize>> = vec![Vec::new(); n];
    for start in 0..n {
        if state[start] != 0 {
            continue;
        }
        let mut stack = vec![(start, 0usize)];
        state[start] = 1;
        while let Some(&(v, i)) = stack.last() {
            if let Some(&w) = out[v].get(i) {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
                if state[w] != 1 {
                    dag[v].push(w);
                }
                if state[w] == 0 {
                    state[w] = 1;
                    stack.push((w, 0));
                }
            } else {
                state[v] = 2;
                order.push(v);
                stack.pop();
            }
        }
    }
    let mut rank = vec![0; n];
    for &v in order.iter().rev() {
        for &w in &dag[v] {
            rank[w] = rank[w].max(rank[v] + 1);
        }
    }
    rank
}

struct Canvas {
    body: String,
}

impl Canvas {
    fn line(&mut self, a: (f32, f32), b: (f32, f32), thick: bool, dashed: bool) {
        let width = if thick { 1.8 } else { 0.7 };
        let dash = if dashed { "\"dashed\"" } else { "none" };
        let _ = writeln!(
            self.body,
            "place(top + left, line(start: ({:.1}pt, {:.1}pt), end: ({:.1}pt, {:.1}pt), stroke: (thickness: {width}pt, dash: {dash})))",
            a.0, a.1, b.0, b.1
        );
    }

    fn polygon(&mut self, points: &[(f32, f32)], fill: &str, stroke: &str) {
        let pts = points
            .iter()
            .map(|p| format!("({:.1}pt, {:.1}pt)", p.0, p.1))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            self.body,
            "place(top + left, polygon(fill: {fill}, stroke: {stroke}, {pts}))"
        );
    }

    fn arrow(&mut self, from: (f32, f32), tip: (f32, f32)) {
        let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
        let len = dx.hypot(dy).max(0.1);
        let (ux, uy) = (dx / len, dy / len);
        let base = (tip.0 - ux * 7.0, tip.1 - uy * 7.0);
        self.polygon(
            &[
                tip,
                (base.0 - uy * 3.5, base.1 + ux * 3.5),
                (base.0 + uy * 3.5, base.1 - ux * 3.5),
            ],
            "black",
            "none",
        );
    }

    /// `(x, y)` merkezli ortalanmış metin kutusu.
    fn text(&mut self, center: (f32, f32), size: (f32, f32), label: &str, fill: &str) {
        let _ = writeln!(
            self.body,
            "place(top + left, dx: {:.1}pt, dy: {:.1}pt, box(width: {:.1}pt, height: {:.1}pt, fill: {fill}, align(center + horizon, text(size: {FONT}pt, {}))))",
            center.0 - size.0 / 2.0,
            center.1 - size.1 / 2.0,
            size.0,
            size.1,
            typst_str(label)
        );
    }

    fn rect(&mut self, center: (f32, f32), size: (f32, f32), radius: f32, fill: &str) {
        let _ = writeln!(
            self.body,
            "place(top + left, dx: {:.1}pt, dy: {:.1}pt, rect(width: {:.1}pt, height: {:.1}pt, radius: {radius:.1}pt, fill: {fill}, stroke: 0.8pt + rgb(\"#4a5a8a\")))",
            center.0 - size.0 / 2.0,
            center.1 - size.1 / 2.0,
            size.0,
            size.1
        );
    }

    fn finish(self, width: f32, height: f32) -> String {
        let scale = (MAX_W / width).min(MAX_H / height).min(1.0);
        let body = format!(
            "box(width: {width:.1}pt, height: {height:.1}pt, {{\n{}}})",
            self.body
        );
        let body = if scale < 1.0 {
            // 0.00% ölçek Typst'te 1/0 ve tiny-skia'da bozuk ters matris üretir.
            let pct = (scale * 100.0).max(0.01);
            format!("scale(x: {pct:.2}%, y: {pct:.2}%, reflow: true, {body})")
        } else {
            body
        };
        format!("#align(center, block(breakable: false, {body}));")
    }
}

const NODE_FILL: &str = "rgb(\"#e8edfb\")";

fn draw_node(c: &mut Canvas, n: &Node, p: (f32, f32), s: (f32, f32)) {
    let (x, y, w, h) = (p.0, p.1, s.0, s.1);
    let stroke = "0.8pt + rgb(\"#4a5a8a\")";
    match n.shape {
        Shape::Rect => c.rect(p, s, 0.0, NODE_FILL),
        Shape::Round => c.rect(p, s, 6.0, NODE_FILL),
        Shape::Stadium | Shape::Circle => c.rect(p, s, h / 2.0, NODE_FILL),
        Shape::Database => c.rect(p, s, 8.0, NODE_FILL),
        Shape::Sub => {
            c.rect(p, s, 0.0, NODE_FILL);
            c.rect(p, ((w - 10.0).max(2.0), h), 0.0, NODE_FILL);
        }
        Shape::Diamond => c.polygon(
            &[
                (x, y - h / 2.0),
                (x + w / 2.0, y),
                (x, y + h / 2.0),
                (x - w / 2.0, y),
            ],
            NODE_FILL,
            stroke,
        ),
        Shape::Hexagon => c.polygon(
            &[
                (x - w / 2.0, y),
                (x - w / 2.0 + 10.0, y - h / 2.0),
                (x + w / 2.0 - 10.0, y - h / 2.0),
                (x + w / 2.0, y),
                (x + w / 2.0 - 10.0, y + h / 2.0),
                (x - w / 2.0 + 10.0, y + h / 2.0),
            ],
            NODE_FILL,
            stroke,
        ),
    }
    c.text(p, s, &n.label, "none");
}

/// Merkezden `toward` yönündeki düğüm sınırı.
fn boundary(shape: Shape, p: (f32, f32), s: (f32, f32), toward: (f32, f32)) -> (f32, f32) {
    let (dx, dy) = (toward.0 - p.0, toward.1 - p.1);
    if dx.abs() < 0.01 && dy.abs() < 0.01 {
        return p;
    }
    let (hw, hh) = (s.0 / 2.0, s.1 / 2.0);
    let t = match shape {
        Shape::Diamond => 1.0 / (dx.abs() / hw + dy.abs() / hh),
        Shape::Circle => hw / dx.hypot(dy),
        _ => (hw / dx.abs().max(0.001)).min(hh / dy.abs().max(0.001)),
    };
    (p.0 + dx * t, p.1 + dy * t)
}

fn flowchart(dir: &str, lines: &[String]) -> Result<String, String> {
    let horizontal = matches!(dir, "LR" | "RL");
    let reversed = matches!(dir, "BT" | "RL");
    if !matches!(dir, "TD" | "TB" | "LR" | "RL" | "BT") {
        return Err(format!("bilinmeyen yön: {dir}"));
    }
    let g = parse_flow(lines)?;
    let rank = ranks(&g);
    let layers = rank.iter().max().map_or(0, |m| m + 1);
    let mut order: Vec<Vec<usize>> = vec![Vec::new(); layers];
    for (i, &r) in rank.iter().enumerate() {
        order[r].push(i);
    }
    // Ağırlık merkezi sıralaması kenar kesişimlerini azaltır.
    let mut slot = vec![0.0f32; g.nodes.len()];
    for sweep in 0..4 {
        let range: Vec<usize> = if sweep % 2 == 0 {
            (0..layers).collect()
        } else {
            (0..layers).rev().collect()
        };
        for l in range {
            let mut keyed: Vec<(f32, usize)> = order[l]
                .iter()
                .enumerate()
                .map(|(i, &v)| {
                    let near: Vec<f32> = g
                        .edges
                        .iter()
                        .filter_map(|e| {
                            let other = if e.from == v {
                                e.to
                            } else if e.to == v {
                                e.from
                            } else {
                                return None;
                            };
                            (rank[other] != l && sweep > 0 || rank[other] < l).then(|| slot[other])
                        })
                        .collect();
                    let key = if near.is_empty() {
                        i as f32
                    } else {
                        near.iter().sum::<f32>() / near.len() as f32
                    };
                    (key, v)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
            order[l] = keyed.iter().map(|k| k.1).collect();
            let half = order[l].len() as f32 / 2.0;
            for (i, &v) in order[l].iter().enumerate() {
                slot[v] = i as f32 - half;
            }
        }
    }

    let sizes: Vec<(f32, f32)> = g.nodes.iter().map(node_size).collect();
    let along = |v: usize| if horizontal { sizes[v].0 } else { sizes[v].1 };
    let across = |v: usize| if horizontal { sizes[v].1 } else { sizes[v].0 };
    let gap_across = 22.0;
    let label_room = g
        .edges
        .iter()
        .map(|e| {
            let s = text_size(&e.label);
            if horizontal { s.0 } else { s.1 }
        })
        .fold(0.0f32, f32::max);
    let gap_along = 30.0 + label_room;
    let widths: Vec<f32> = order
        .iter()
        .map(|l| {
            l.iter().map(|&v| across(v)).sum::<f32>()
                + gap_across * (l.len().saturating_sub(1)) as f32
        })
        .collect();
    let total_across = widths.iter().copied().fold(0.0, f32::max);
    let mut pos = vec![(0.0f32, 0.0f32); g.nodes.len()];
    let mut a = 0.0;
    for (l, layer) in order.iter().enumerate() {
        let depth = layer.iter().map(|&v| along(v)).fold(0.0, f32::max);
        let mut c = (total_across - widths[l]) / 2.0;
        for &v in layer {
            pos[v] = (c + across(v) / 2.0, a + depth / 2.0);
            c += across(v) + gap_across;
        }
        a += depth + gap_along;
    }
    let total_along = (a - gap_along).max(1.0);
    // Geri kenarlar ve kendine dönenler için yan boşluk.
    let side = 34.0;
    let to_xy = |p: (f32, f32)| {
        let along = if reversed { total_along - p.1 } else { p.1 };
        if horizontal {
            (along + 4.0, p.0 + 4.0)
        } else {
            (p.0 + 4.0, along + 4.0)
        }
    };
    let pts: Vec<(f32, f32)> = pos.iter().map(|&p| to_xy(p)).collect();

    let mut canvas = Canvas {
        body: String::new(),
    };
    let mut labels = Vec::new();
    for e in &g.edges {
        let (from, to) = (&g.nodes[e.from], &g.nodes[e.to]);
        let (p, q) = (pts[e.from], pts[e.to]);
        let (sp, sq) = (sizes[e.from], sizes[e.to]);
        let forward = rank[e.to] > rank[e.from];
        let path: Vec<(f32, f32)> = if forward {
            vec![boundary(from.shape, p, sp, q), boundary(to.shape, q, sq, p)]
        } else {
            // Yandan dolaşan yol.
            let out = pos[e.from].0.max(pos[e.to].0)
                + across(e.from).max(across(e.to)) / 2.0
                + side / 2.0;
            let mid1 = to_xy((out, pos[e.from].1));
            let mid2 = to_xy((out, pos[e.to].1 + if e.from == e.to { 14.0 } else { 0.0 }));
            vec![
                boundary(from.shape, p, sp, mid1),
                mid1,
                mid2,
                boundary(to.shape, q, sq, mid2),
            ]
        };
        for w in path.windows(2) {
            canvas.line(w[0], w[1], e.thick, e.dashed);
        }
        if e.arrow && path.len() >= 2 {
            canvas.arrow(path[path.len() - 2], path[path.len() - 1]);
        }
        if e.back_arrow && path.len() >= 2 {
            canvas.arrow(path[1], path[0]);
        }
        if !e.label.is_empty() {
            let i = (path.len() - 1) / 2;
            let mid = (
                (path[i].0 + path[i + 1].0) / 2.0,
                (path[i].1 + path[i + 1].1) / 2.0,
            );
            labels.push((mid, e.label.clone()));
        }
    }
    for (i, n) in g.nodes.iter().enumerate() {
        draw_node(&mut canvas, n, pts[i], sizes[i]);
    }
    for (mid, label) in labels {
        let (w, h) = text_size(&label);
        canvas.text(mid, (w + 6.0, h), &label, "white");
    }
    let (mut w, mut h) = if horizontal {
        (total_along, total_across)
    } else {
        (total_across, total_along)
    };
    if g.edges.iter().any(|e| rank[e.to] <= rank[e.from]) {
        if horizontal {
            h += side;
        } else {
            w += side;
        }
    }
    Ok(canvas.finish(w + 8.0, h + 8.0))
}

enum Event {
    Message {
        from: usize,
        to: usize,
        text: String,
        dashed: bool,
        head: char,
    },
    Note {
        left: usize,
        right: usize,
        side: i8,
        text: String,
    },
    Divider(String),
}

fn sequence(lines: &[String]) -> Result<String, String> {
    let mut actors: Vec<(String, String)> = Vec::new();
    let mut events = Vec::new();
    let mut number = false;
    let mut title = None;
    let actor = |actors: &mut Vec<(String, String)>, id: &str| -> Result<usize, String> {
        let id = id.trim();
        check_label(id)?;
        Ok(match actors.iter().position(|a| a.0 == id) {
            Some(i) => i,
            None => {
                actors.push((id.to_owned(), id.to_owned()));
                actors.len() - 1
            }
        })
    };
    for line in lines {
        if events.len() >= MAX_EDGES || actors.len() >= 30 {
            return Err("diyagram çok büyük".into());
        }
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        match word {
            "participant" | "actor" => {
                let (id, name) = rest.split_once(" as ").unwrap_or((rest, rest));
                let name = clean_label(name);
                check_label(&name)?;
                let i = actor(&mut actors, id)?;
                actors[i].1 = name;
            }
            "autonumber" => number = true,
            "title" | "title:" => {
                check_label(rest)?;
                title = Some(rest.to_owned());
            }
            "activate" | "deactivate" | "create" | "destroy" | "links" | "link" => {}
            "loop" | "alt" | "else" | "opt" | "par" | "and" | "critical" | "break" | "rect"
            | "box" | "end" => {
                let label = if word == "end" {
                    "end".into()
                } else {
                    check_label(rest)?;
                    format!("{word} {rest}").trim().to_owned()
                };
                check_label(&label)?;
                events.push(Event::Divider(label));
            }
            "Note" | "note" => {
                let (place, text) = rest.split_once(':').ok_or("notta ':' yok")?;
                let place = place.trim();
                let (side, names) = if let Some(n) = place.strip_prefix("left of ") {
                    (-1, n)
                } else if let Some(n) = place.strip_prefix("right of ") {
                    (1, n)
                } else if let Some(n) = place.strip_prefix("over ") {
                    (0, n)
                } else {
                    return Err("geçersiz not".into());
                };
                let text = clean_label(text);
                check_label(&text)?;
                let (a, b) = names.split_once(',').unwrap_or((names, names));
                let (a, b) = (actor(&mut actors, a)?, actor(&mut actors, b)?);
                events.push(Event::Note {
                    left: a.min(b),
                    right: a.max(b),
                    side,
                    text,
                });
            }
            _ => {
                let (head_part, text) = line.split_once(':').unwrap_or((line, ""));
                const ARROWS: &[(&str, bool, char)] = &[
                    ("-->>", true, '>'),
                    ("->>", false, '>'),
                    ("--x", true, 'x'),
                    ("-x", false, 'x'),
                    ("--)", true, ')'),
                    ("-)", false, ')'),
                    ("-->", true, ' '),
                    ("->", false, ' '),
                ];
                let (at, arrow) = ARROWS
                    .iter()
                    .filter_map(|a| head_part.find(a.0).map(|i| (i, a)))
                    .min_by_key(|(i, a)| (*i, usize::MAX - a.0.len()))
                    .ok_or_else(|| format!("çözümlenemeyen satır: {line}"))?;
                let text = clean_label(text);
                check_label(&text)?;
                let from = actor(&mut actors, &head_part[..at])?;
                let to = head_part[at + arrow.0.len()..]
                    .trim()
                    .trim_start_matches(['+', '-']);
                let to = actor(&mut actors, to)?;
                events.push(Event::Message {
                    from,
                    to,
                    text,
                    dashed: arrow.1,
                    head: arrow.2,
                });
            }
        }
    }
    if actors.is_empty() {
        return Err("katılımcı yok".into());
    }

    let longest = events
        .iter()
        .filter_map(|e| match e {
            Event::Message { text, from, to, .. } => {
                Some(text_size(text).0 / from.abs_diff(*to).max(1) as f32)
            }
            _ => None,
        })
        .chain(actors.iter().map(|a| text_size(&a.1).0))
        .fold(0.0f32, f32::max);
    let col = (longest + 30.0).clamp(90.0, 220.0);
    let x = |i: usize| col / 2.0 + i as f32 * col + 40.0;
    let head_h = actors
        .iter()
        .map(|a| text_size(&a.1).1 + 12.0)
        .fold(24.0, f32::max);
    let top = if title.is_some() { 18.0 } else { 2.0 };

    let mut body = Canvas {
        body: String::new(),
    };
    let mut y = top + head_h + 12.0;
    let mut seq = 0;
    for event in &events {
        match event {
            Event::Message {
                from,
                to,
                text,
                dashed,
                head,
            } => {
                seq += 1;
                let text = if number {
                    format!("{seq}. {text}")
                } else {
                    text.clone()
                };
                let (tw, th) = text_size(&text);
                y += th + 4.0;
                let (a, b) = (x(*from), x(*to));
                let (prev, tip) = if from == to {
                    body.line((a, y), (a + 30.0, y), false, *dashed);
                    body.line((a + 30.0, y), (a + 30.0, y + 12.0), false, *dashed);
                    body.line((a + 30.0, y + 12.0), (a, y + 12.0), false, *dashed);
                    body.text(
                        (a + 6.0 + tw / 2.0, y - th / 2.0),
                        (tw + 4.0, th),
                        &text,
                        "none",
                    );
                    y += 12.0;
                    ((a + 30.0, y), (a, y))
                } else {
                    body.line((a, y), (b, y), false, *dashed);
                    body.text(
                        ((a + b) / 2.0, y - th / 2.0 - 1.0),
                        (tw + 6.0, th),
                        &text,
                        "white",
                    );
                    ((a, y), (b, y))
                };
                match head {
                    '>' => body.arrow(prev, tip),
                    ')' => {
                        let d = if tip.0 >= prev.0 { -7.0 } else { 7.0 };
                        body.line((tip.0 + d, tip.1 - 4.0), tip, false, false);
                        body.line((tip.0 + d, tip.1 + 4.0), tip, false, false);
                    }
                    'x' => {
                        body.line(
                            (tip.0 - 4.0, tip.1 - 4.0),
                            (tip.0 + 4.0, tip.1 + 4.0),
                            true,
                            false,
                        );
                        body.line(
                            (tip.0 - 4.0, tip.1 + 4.0),
                            (tip.0 + 4.0, tip.1 - 4.0),
                            true,
                            false,
                        );
                    }
                    _ => {}
                }
                y += 12.0;
            }
            Event::Note {
                left,
                right,
                side,
                text,
            } => {
                let (tw, th) = text_size(text);
                let (cx, w) = match side {
                    -1 => (x(*left) - (tw + 14.0) / 2.0 - 6.0, tw + 14.0),
                    1 => (x(*right) + (tw + 14.0) / 2.0 + 6.0, tw + 14.0),
                    _ => (
                        (x(*left) + x(*right)) / 2.0,
                        (x(*right) - x(*left) + 40.0).max(tw + 14.0),
                    ),
                };
                body.rect(
                    (cx, y + th / 2.0 + 4.0),
                    (w, th + 8.0),
                    0.0,
                    "rgb(\"#fff5ad\")",
                );
                body.text((cx, y + th / 2.0 + 4.0), (w, th), text, "none");
                y += th + 18.0;
            }
            Event::Divider(label) => {
                let right = x(actors.len() - 1) + col / 2.0;
                body.line((4.0, y + 4.0), (right, y + 4.0), false, true);
                let (tw, _) = text_size(label);
                body.text(
                    (8.0 + tw / 2.0, y + 10.0),
                    (tw + 6.0, LINE_H),
                    label,
                    "white",
                );
                y += 20.0;
            }
        }
    }
    let height = y + head_h + 4.0;
    let width = x(actors.len() - 1) + col / 2.0 + 40.0;
    let mut canvas = Canvas {
        body: String::new(),
    };
    for (i, a) in actors.iter().enumerate() {
        canvas.line((x(i), top + head_h), (x(i), y + 4.0), false, true);
        for cy in [top + head_h / 2.0, y + 4.0 + head_h / 2.0] {
            canvas.rect((x(i), cy), (col - 16.0, head_h), 3.0, NODE_FILL);
            canvas.text((x(i), cy), (col - 16.0, head_h), &a.1, "none");
        }
    }
    if let Some(title) = title {
        canvas.text((width / 2.0, 8.0), (width, LINE_H + 2.0), &title, "none");
    }
    canvas.body.push_str(&body.body);
    Ok(canvas.finish(width, height + 4.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(src: &str) -> Graph {
        let lines = statements(src);
        parse_flow(&lines[1..]).expect("akış çözümlemesi")
    }

    #[test]
    fn flow_shapes_labels_and_chains() {
        let g = flow(
            "graph TD\n  A[Başla] --> B{Karar?}\n  B -->|evet| C((Son))\n  B -- hayır --> D([x]) -.-> A\n  E & F ==> D",
        );
        assert_eq!(g.nodes.len(), 6);
        assert_eq!(g.edges.len(), 6);
        assert_eq!(g.nodes[1].shape, Shape::Diamond);
        assert_eq!(g.edges[1].label, "evet");
        assert_eq!(g.edges[2].label, "hayır");
        assert!(g.edges[3].dashed);
        assert!(g.edges[4].thick);
        let r = ranks(&g);
        assert!(r[0] < r[1] && r[1] < r[2], "{r:?}");
    }

    #[test]
    fn supported_and_unsupported() {
        for src in [
            "graph LR; a-->b; b-->a",
            "flowchart TD\n a --> a",
            "sequenceDiagram\n participant A as Ayşe\n A->>+B: selam\n B-->>-A: #\"$\n Note over A,B: not\n loop her gün\n A-)A: kendine\n end",
        ] {
            let out = draw(src).unwrap_or_else(|e| panic!("{src}: {e}"));
            assert!(out.starts_with("#align"));
        }
        for src in ["gantt\n title x", "graph TD\n -->", "", "graph XY\n a-->b"] {
            assert!(draw(src).is_err(), "{src:?}");
        }
    }

    #[test]
    fn rejects_oversized_source() {
        let src = format!("graph TD\n  A[{}]", "a".repeat(MAX_SOURCE));
        assert!(src.len() > MAX_SOURCE);
        assert_eq!(draw(&src), Err("diyagram çok büyük".into()));
    }

    #[test]
    fn rejects_oversized_labels() {
        let long = "a".repeat(MAX_LABEL + 1);
        for src in [
            format!("graph TD\n  A -- {long} --> B"),
            format!("graph TD\n  A -->|{long}| B"),
            format!("graph TD\n  A[{long}]"),
            format!("graph TD\n  {long} --> B"),
            format!("sequenceDiagram\n  participant A as {long}\n  A->>B: hi"),
            format!("sequenceDiagram\n  participant {long}\n  A->>B: hi"),
            format!("sequenceDiagram\n  {long}->>B: hi"),
            format!("sequenceDiagram\n  A->>B: {long}"),
            format!("sequenceDiagram\n  Note over A,B: {long}"),
            format!("sequenceDiagram\n  title {long}\n  A->>B: hi"),
            format!("sequenceDiagram\n  loop {long}\n  A->>B: hi\n  end"),
        ] {
            assert_eq!(draw(&src), Err("etiket çok uzun".into()), "{src}");
        }
        let ok = "a".repeat(MAX_LABEL);
        assert!(draw(&format!("graph TD\n  A[{ok}] -- {ok} --> B")).is_ok());
        assert!(
            draw(&format!(
                "sequenceDiagram\n  participant A as {ok}\n  A->>B: {ok}"
            ))
            .is_ok()
        );
    }

    #[test]
    fn canvas_finish_clamps_minimum_scale() {
        let normal = Canvas {
            body: String::new(),
        }
        .finish(200.0, 100.0);
        assert!(!normal.contains("scale("), "{normal}");
        let half = Canvas {
            body: String::new(),
        }
        .finish(MAX_W * 2.0, 100.0);
        assert!(
            half.contains("scale(x: 50.00%, y: 50.00%, reflow: true,"),
            "{half}"
        );
        let huge = Canvas {
            body: String::new(),
        }
        .finish(1e8, 100.0);
        assert!(!huge.contains("0.00%"), "{huge}");
        assert!(
            huge.contains("scale(x: 0.01%, y: 0.01%, reflow: true,"),
            "{huge}"
        );
        let inf = Canvas {
            body: String::new(),
        }
        .finish(f32::INFINITY, 100.0);
        assert!(!inf.contains("0.00%"), "{inf}");
        assert!(
            inf.contains("scale(x: 0.01%, y: 0.01%, reflow: true,"),
            "{inf}"
        );
    }
}
