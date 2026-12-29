//! LaTeX formülünü Typst matematik koduna çevirir.
//!
//! Güvenlik: çıktıya kullanıcıdan gelen hiçbir karakter Typst sözdizimi olarak geçmez.
//! Yalnızca tek harfler, rakamlar, kaçışlanmış noktalama, sembol tablosundaki Unicode
//! karakterler ve burada yazılan işlev adları üretilir; `\text{}` içeriği dize sabitidir.

use super::typst_str;

/// İç içe grup sınırı; bozuk girdide yığın taşmasını önler.
const MAX_DEPTH: usize = 40;
/// Daha uzun formül kod olarak gösterilir.
const MAX_LEN: usize = 8000;
/// Matris hücre sınırı; küçük girdiden dev çıktı üretilmesini önler.
const MAX_MATRIX_CELLS: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Cmd(String),
    Ch(char),
    Open,
    Close,
    Sup,
    Sub,
    Amp,
    Newline,
    Space,
}

fn tokenize(src: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut it = src.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.peek().copied() {
                Some(n) if n.is_ascii_alphabetic() => {
                    let mut name = String::new();
                    while let Some(n) = it.peek().copied().filter(char::is_ascii_alphabetic) {
                        name.push(n);
                        it.next();
                    }
                    if it.peek() == Some(&'*') {
                        it.next();
                        name.push('*');
                    }
                    out.push(Tok::Cmd(name));
                }
                Some('\\') => {
                    it.next();
                    out.push(Tok::Newline);
                }
                Some(n) => {
                    it.next();
                    out.push(Tok::Cmd(n.to_string()));
                }
                None => out.push(Tok::Cmd(String::new())),
            },
            '%' => {
                for n in it.by_ref() {
                    if n == '\n' {
                        break;
                    }
                }
            }
            '{' => out.push(Tok::Open),
            '}' => out.push(Tok::Close),
            '^' => out.push(Tok::Sup),
            '_' => out.push(Tok::Sub),
            '&' => out.push(Tok::Amp),
            c if c.is_whitespace() => out.push(Tok::Space),
            c => out.push(Tok::Ch(c)),
        }
    }
    out
}

#[rustfmt::skip]
const SYMBOLS: &[(&str, &str)] = &[
    ("alpha", "α"), ("beta", "β"), ("gamma", "γ"), ("delta", "δ"), ("epsilon", "ϵ"),
    ("varepsilon", "ε"), ("zeta", "ζ"), ("eta", "η"), ("theta", "θ"), ("vartheta", "ϑ"),
    ("iota", "ι"), ("kappa", "κ"), ("lambda", "λ"), ("mu", "μ"), ("nu", "ν"), ("xi", "ξ"),
    ("omicron", "ο"), ("pi", "π"), ("varpi", "ϖ"), ("rho", "ρ"), ("varrho", "ϱ"),
    ("sigma", "σ"), ("varsigma", "ς"), ("tau", "τ"), ("upsilon", "υ"), ("phi", "ϕ"),
    ("varphi", "φ"), ("chi", "χ"), ("psi", "ψ"), ("omega", "ω"), ("Gamma", "Γ"),
    ("Delta", "Δ"), ("Theta", "Θ"), ("Lambda", "Λ"), ("Xi", "Ξ"), ("Pi", "Π"),
    ("Sigma", "Σ"), ("Upsilon", "Υ"), ("Phi", "Φ"), ("Psi", "Ψ"), ("Omega", "Ω"),
    ("sum", "∑"), ("prod", "∏"), ("coprod", "∐"), ("int", "∫"), ("iint", "∬"),
    ("iiint", "∭"), ("oint", "∮"), ("bigcup", "⋃"), ("bigcap", "⋂"), ("bigoplus", "⨁"),
    ("bigotimes", "⨂"), ("bigvee", "⋁"), ("bigwedge", "⋀"), ("infty", "∞"),
    ("partial", "∂"), ("nabla", "∇"), ("forall", "∀"), ("exists", "∃"), ("nexists", "∄"),
    ("emptyset", "∅"), ("varnothing", "∅"), ("neg", "¬"), ("lnot", "¬"), ("pm", "±"),
    ("mp", "∓"), ("times", "×"), ("div", "÷"), ("cdot", "⋅"), ("ast", "∗"), ("star", "⋆"),
    ("circ", "∘"), ("bullet", "∙"), ("oplus", "⊕"), ("ominus", "⊖"), ("otimes", "⊗"),
    ("odot", "⊙"), ("wedge", "∧"), ("land", "∧"), ("vee", "∨"), ("lor", "∨"), ("cap", "∩"),
    ("cup", "∪"), ("setminus", "∖"), ("le", "≤"), ("leq", "≤"), ("ge", "≥"), ("geq", "≥"),
    ("leqslant", "⩽"), ("geqslant", "⩾"), ("ne", "≠"), ("neq", "≠"), ("ll", "≪"),
    ("gg", "≫"), ("equiv", "≡"), ("approx", "≈"), ("cong", "≅"), ("sim", "∼"),
    ("simeq", "≃"), ("propto", "∝"), ("doteq", "≐"), ("prec", "≺"), ("succ", "≻"),
    ("preceq", "⪯"), ("succeq", "⪰"), ("in", "∈"), ("notin", "∉"), ("ni", "∋"),
    ("subset", "⊂"), ("supset", "⊃"), ("subseteq", "⊆"), ("supseteq", "⊇"),
    ("subsetneq", "⊊"), ("perp", "⟂"), ("parallel", "∥"), ("mid", "∣"), ("models", "⊨"),
    ("vdash", "⊢"), ("dashv", "⊣"), ("top", "⊤"), ("bot", "⊥"), ("to", "→"),
    ("rightarrow", "→"), ("leftarrow", "←"), ("gets", "←"), ("leftrightarrow", "↔"),
    ("Rightarrow", "⇒"), ("Leftarrow", "⇐"), ("Leftrightarrow", "⇔"), ("implies", "⟹"),
    ("impliedby", "⟸"), ("iff", "⟺"), ("mapsto", "↦"), ("longrightarrow", "⟶"),
    ("longleftarrow", "⟵"), ("longleftrightarrow", "⟷"), ("Longrightarrow", "⟹"),
    ("longmapsto", "⟼"), ("hookrightarrow", "↪"), ("hookleftarrow", "↩"), ("uparrow", "↑"),
    ("downarrow", "↓"), ("Uparrow", "⇑"), ("Downarrow", "⇓"), ("updownarrow", "↕"),
    ("nearrow", "↗"), ("searrow", "↘"), ("rightharpoonup", "⇀"), ("rightleftharpoons", "⇌"),
    ("dots", "…"), ("ldots", "…"), ("dotsc", "…"), ("cdots", "⋯"), ("dotsb", "⋯"),
    ("vdots", "⋮"), ("ddots", "⋱"), ("aleph", "ℵ"), ("hbar", "ℏ"), ("ell", "ℓ"),
    ("Re", "ℜ"), ("Im", "ℑ"), ("wp", "℘"), ("angle", "∠"), ("triangle", "△"),
    ("square", "□"), ("Box", "□"), ("degree", "°"), ("prime", "′"), ("therefore", "∴"),
    ("because", "∵"), ("dagger", "†"), ("ddagger", "‡"), ("checkmark", "✓"),
    ("backslash", "∖"),
];

fn symbol(name: &str) -> Option<&'static str> {
    SYMBOLS.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

fn delimiter(name: &str) -> Option<&'static str> {
    Some(match name {
        "{" | "lbrace" => "{",
        "}" | "rbrace" => "}",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "|" | "Vert" | "lVert" | "rVert" => "‖",
        "vert" | "lvert" | "rvert" => "|",
        "lbrack" => "[",
        "rbrack" => "]",
        _ => return None,
    })
}

/// Typst'te önceden tanımlı işleç adları.
const OPERATORS: &[&str] = &[
    "arccos", "arcsin", "arctan", "arg", "cos", "cosh", "cot", "coth", "csc", "deg", "det", "dim",
    "exp", "gcd", "hom", "inf", "ker", "lg", "lim", "liminf", "limsup", "ln", "log", "max", "min",
    "mod", "Pr", "sec", "sin", "sinh", "sup", "tan", "tanh",
];

/// Tek karakteri Typst matematiğinde düz karakter olacak biçimde yazar.
fn literal(c: char) -> String {
    if c.is_alphanumeric() || matches!(c, '+' | '-' | '=' | '<' | '>') {
        c.to_string()
    } else if c.is_control() {
        String::new()
    } else {
        format!("\\{c}")
    }
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    depth: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Stop {
    End,
    Brace,
    Bracket,
    Right,
    /// Ortam gövdesi: `&`, `\\` veya `\end` hücreyi bitirir.
    Cell,
}

type Res = Result<String, String>;

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }

    fn skip_space(&mut self) {
        while self.peek() == Some(&Tok::Space) {
            self.pos += 1;
        }
    }

    fn deeper(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            Err("formül çok derin".into())
        } else {
            Ok(())
        }
    }

    fn seq(&mut self, stop: Stop) -> Res {
        self.deeper()?;
        let mut atoms: Vec<String> = Vec::new();
        loop {
            self.skip_space();
            let Some(tok) = self.peek() else {
                if matches!(stop, Stop::Brace | Stop::Bracket | Stop::Right) {
                    return Err("kapanmayan grup".into());
                }
                break;
            };
            match tok {
                Tok::Close => {
                    if stop == Stop::Brace {
                        self.pos += 1;
                        break;
                    }
                    return Err("fazladan }".into());
                }
                Tok::Ch(']') if stop == Stop::Bracket => {
                    self.pos += 1;
                    break;
                }
                Tok::Cmd(c) if c == "right" && stop == Stop::Right => break,
                Tok::Cmd(c) if c == "end" && stop == Stop::Cell => break,
                Tok::Amp | Tok::Newline if stop == Stop::Cell => break,
                Tok::Sup | Tok::Sub => {
                    let sup = self.next() == Some(Tok::Sup);
                    let arg = self.argument()?;
                    let base = atoms.pop().unwrap_or_else(|| "\"\"".into());
                    let op = if sup { '^' } else { '_' };
                    atoms.push(format!("{base}{op}({arg})"));
                }
                Tok::Ch('\'') => {
                    self.pos += 1;
                    let base = atoms.pop().unwrap_or_else(|| "\"\"".into());
                    atoms.push(format!("{base}'"));
                }
                _ => {
                    if let Some(a) = self.atom()?
                        && !a.is_empty()
                    {
                        atoms.push(a);
                    }
                }
            }
        }
        self.depth -= 1;
        // Sondaki satır sonu kapanış `$` işaretini kaçışlardı.
        while atoms.last().is_some_and(|a| a == "\\ ") {
            atoms.pop();
        }
        Ok(atoms.join(" "))
    }

    /// Komut argümanı: `{...}` grubu ya da tek atom.
    fn argument(&mut self) -> Res {
        self.skip_space();
        self.deeper()?;
        let out = match self.peek() {
            Some(Tok::Open) => {
                self.pos += 1;
                self.seq(Stop::Brace)?
            }
            Some(Tok::Ch(c)) if c.is_ascii_digit() => {
                let c = *c;
                self.pos += 1;
                c.to_string()
            }
            Some(Tok::Close | Tok::Amp | Tok::Newline | Tok::Sup | Tok::Sub) | None => {
                return Err("eksik argüman".into());
            }
            _ => self.atom()?.unwrap_or_default(),
        };
        self.depth -= 1;
        Ok(non_empty(out))
    }

    /// `\text{..}` gibi komutların ham metin argümanı.
    fn raw_argument(&mut self) -> Res {
        self.skip_space();
        if self.peek() != Some(&Tok::Open) {
            return match self.next() {
                Some(Tok::Ch(c)) => Ok(c.to_string()),
                _ => Err("eksik argüman".into()),
            };
        }
        self.pos += 1;
        let mut depth = 0usize;
        let mut out = String::new();
        loop {
            match self.next().ok_or("kapanmayan grup")? {
                Tok::Open => depth += 1,
                Tok::Close if depth == 0 => break,
                Tok::Close => depth -= 1,
                Tok::Ch(c) => out.push(c),
                Tok::Space => out.push(' '),
                Tok::Cmd(c) if c.len() == 1 && !c.chars().all(char::is_alphabetic) => {
                    out.push_str(&c);
                }
                Tok::Cmd(c) => return Err(format!("metin içinde \\{c} desteklenmiyor")),
                Tok::Sup => out.push('^'),
                Tok::Sub => out.push('_'),
                Tok::Amp => out.push('&'),
                Tok::Newline => out.push(' '),
            }
        }
        Ok(out)
    }

    fn delim_token(&mut self) -> Result<Option<String>, String> {
        self.skip_space();
        match self.next() {
            Some(Tok::Ch('.')) => Ok(None),
            Some(Tok::Ch('<')) => Ok(Some("\\⟨".into())),
            Some(Tok::Ch('>')) => Ok(Some("\\⟩".into())),
            Some(Tok::Ch(c)) => Ok(Some(literal(c))),
            Some(Tok::Cmd(c)) => delimiter(&c)
                .map(|d| Some(format!("\\{d}")))
                .ok_or_else(|| format!("bilinmeyen ayraç \\{c}")),
            _ => Err("eksik ayraç".into()),
        }
    }

    fn atom(&mut self) -> Result<Option<String>, String> {
        let Some(tok) = self.next() else {
            return Ok(None);
        };
        Ok(match tok {
            Tok::Space => None,
            Tok::Open => Some(non_empty(self.seq(Stop::Brace)?)),
            Tok::Close => return Err("fazladan }".into()),
            Tok::Amp => Some("&".into()),
            Tok::Newline => Some("\\ ".into()),
            Tok::Sup | Tok::Sub => return Err("beklenmeyen ^ veya _".into()),
            Tok::Ch(c) if c.is_ascii_digit() => {
                let mut num = c.to_string();
                while let Some(Tok::Ch(n)) = self.peek() {
                    let dot = *n == '.'
                        && matches!(self.toks.get(self.pos + 1), Some(Tok::Ch(d)) if d.is_ascii_digit());
                    if !n.is_ascii_digit() && !dot {
                        break;
                    }
                    num.push(*n);
                    self.pos += 1;
                }
                Some(num)
            }
            Tok::Ch('~') => Some("space".into()),
            Tok::Ch(c) => Some(literal(c)),
            Tok::Cmd(name) => {
                self.deeper()?;
                let out = self.command(&name)?;
                self.depth -= 1;
                Some(out)
            }
        })
    }

    fn command(&mut self, name: &str) -> Res {
        if let Some(s) = symbol(name) {
            return Ok(s.into());
        }
        // `√` Typst'te kök sözdizimidir.
        if name == "surd" {
            return Ok("\\√".into());
        }
        let base = name.trim_end_matches('*');
        if OPERATORS.contains(&base) {
            return Ok(base.into());
        }
        if let Some(d) = delimiter(name) {
            return Ok(format!("\\{d}"));
        }
        let wrap = |f: &str, a: String| format!("{f}({a})");
        Ok(match base {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let a = self.argument()?;
                let b = self.argument()?;
                format!("frac({a}, {b})")
            }
            "binom" | "dbinom" | "tbinom" => {
                let a = self.argument()?;
                let b = self.argument()?;
                format!("binom({a}, {b})")
            }
            "sqrt" => {
                self.skip_space();
                if self.peek() == Some(&Tok::Ch('[')) {
                    self.pos += 1;
                    let n = non_empty(self.seq(Stop::Bracket)?);
                    let a = self.argument()?;
                    format!("root({n}, {a})")
                } else {
                    wrap("sqrt", self.argument()?)
                }
            }
            "text" | "textrm" | "textsf" | "texttt" | "mbox" => typst_str(&self.raw_argument()?),
            "textbf" => format!("bold({})", typst_str(&self.raw_argument()?)),
            "textit" => format!("italic({})", typst_str(&self.raw_argument()?)),
            "operatorname" => {
                let t = typst_str(&self.raw_argument()?);
                if name.ends_with('*') {
                    format!("op({t}, limits: #true)")
                } else {
                    format!("op({t})")
                }
            }
            "mathrm" | "mathup" => wrap("upright", self.argument()?),
            "mathbf" => format!("bold(upright({}))", self.argument()?),
            "boldsymbol" | "bm" | "pmb" => wrap("bold", self.argument()?),
            "mathit" => wrap("italic", self.argument()?),
            "mathbb" => wrap("bb", self.argument()?),
            "mathcal" | "mathscr" => wrap("cal", self.argument()?),
            "mathfrak" => wrap("frak", self.argument()?),
            "mathsf" => wrap("sans", self.argument()?),
            "mathtt" => wrap("mono", self.argument()?),
            "hat" | "widehat" => wrap("hat", self.argument()?),
            "tilde" | "widetilde" => wrap("tilde", self.argument()?),
            "bar" => wrap("macron", self.argument()?),
            "vec" | "overrightarrow" => wrap("arrow", self.argument()?),
            "dot" => wrap("dot", self.argument()?),
            "ddot" => wrap("dot.double", self.argument()?),
            "check" => wrap("caron", self.argument()?),
            "breve" => wrap("breve", self.argument()?),
            "acute" => wrap("acute", self.argument()?),
            "grave" => wrap("grave", self.argument()?),
            "overline" => wrap("overline", self.argument()?),
            "underline" => wrap("underline", self.argument()?),
            "overbrace" => wrap("overbrace", self.argument()?),
            "underbrace" => wrap("underbrace", self.argument()?),
            "cancel" => wrap("cancel", self.argument()?),
            "boxed" => format!("#box(stroke: 0.5pt, inset: 3pt, $ {} $)", self.argument()?),
            "overset" | "stackrel" => {
                let over = self.argument()?;
                let base = self.argument()?;
                format!("limits({base})^({over})")
            }
            "underset" => {
                let under = self.argument()?;
                let base = self.argument()?;
                format!("limits({base})_({under})")
            }
            "pmod" => format!("quad \\( mod {} \\)", self.argument()?),
            "bmod" => "mod".into(),
            "tag" => format!("quad \\( {} \\)", typst_str(&self.raw_argument()?)),
            "label" => {
                self.raw_argument()?;
                String::new()
            }
            "not" => {
                let next = self.atom()?.ok_or("\\not sonrası eksik")?;
                match next.as_str() {
                    "=" => "≠".into(),
                    "∈" => "∉".into(),
                    "⊂" => "⊄".into(),
                    "≡" => "≢".into(),
                    "∃" => "∄".into(),
                    other => format!("cancel({other})"),
                }
            }
            "left" => {
                let open = self.delim_token()?;
                let body = self.seq(Stop::Right)?;
                // `\right`
                self.pos += 1;
                let close = self.delim_token()?;
                let mut parts = Vec::new();
                parts.extend(open);
                parts.extend((!body.is_empty()).then_some(body));
                parts.extend(close);
                format!("lr({})", non_empty(parts.join(" ")))
            }
            "middle" => format!(
                "mid({})",
                non_empty(self.delim_token()?.unwrap_or_default())
            ),
            "right" => return Err("\\left olmadan \\right".into()),
            "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" | "biggl"
            | "biggr" | "Biggl" | "Biggr" | "bigm" | "displaystyle" | "textstyle"
            | "scriptstyle" | "limits" | "nolimits" | "nonumber" | "notag" | "hline" => {
                String::new()
            }
            "," | "thinspace" => "thin".into(),
            ":" | ">" | "medspace" => "med".into(),
            ";" | "thickspace" => "thick".into(),
            "!" => "#h(-0.17em)".into(),
            " " | "\n" => "space".into(),
            "quad" => "quad".into(),
            "qquad" => "wide".into(),
            "%" | "#" | "$" | "&" | "_" => format!("\\{base}"),
            "substack" => {
                self.skip_space();
                if self.next() != Some(Tok::Open) {
                    return Err("eksik argüman".into());
                }
                let mut rows = vec![Vec::new()];
                loop {
                    self.skip_space();
                    match self.peek() {
                        Some(Tok::Close) => break,
                        Some(Tok::Newline) => {
                            self.pos += 1;
                            rows.push(Vec::new());
                        }
                        Some(_) => {
                            let atom = self.atom()?;
                            if let Some(row) = rows.last_mut() {
                                row.extend(atom.filter(|a| !a.is_empty()));
                            }
                        }
                        None => return Err("kapanmayan grup".into()),
                    }
                }
                self.pos += 1;
                rows.iter()
                    .map(|r| r.join(" "))
                    .collect::<Vec<_>>()
                    .join(" \\ ")
            }
            "begin" => {
                let env = self.raw_argument()?;
                self.environment(&env)?
            }
            _ => return Err(format!("desteklenmeyen komut: \\{name}")),
        })
    }

    /// Ortam gövdesini satır ve hücrelere ayırır.
    fn rows(&mut self, env: &str) -> Result<Vec<Vec<String>>, String> {
        let mut rows = vec![Vec::new()];
        loop {
            let cell = self.seq(Stop::Cell)?;
            if let Some(row) = rows.last_mut() {
                row.push(cell);
            }
            match self.next() {
                Some(Tok::Amp) => {}
                Some(Tok::Newline) => {
                    // `\\[4pt]` aralığı yok sayılır.
                    if self.peek() == Some(&Tok::Ch('[')) {
                        while !matches!(self.next(), Some(Tok::Ch(']')) | None) {}
                    }
                    rows.push(Vec::new());
                }
                Some(Tok::Cmd(c)) if c == "end" => {
                    if self.raw_argument()? != env {
                        return Err("ortam kapanışı uyuşmuyor".into());
                    }
                    break;
                }
                _ => return Err("kapanmayan ortam".into()),
            }
        }
        if rows.len() > 1 && rows.last().is_some_and(|r| r.iter().all(String::is_empty)) {
            rows.pop();
        }
        Ok(rows)
    }

    fn environment(&mut self, env: &str) -> Res {
        let base = env.trim_end_matches('*');
        let delim = match base {
            "matrix" | "smallmatrix" | "array" => Some("#none"),
            "pmatrix" => Some("\"(\""),
            "bmatrix" => Some("\"[\""),
            "Bmatrix" => Some("\"{\""),
            "vmatrix" => Some("\"|\""),
            "Vmatrix" => Some("\"‖\""),
            _ => None,
        };
        if base == "array" {
            // Sütun tanımı.
            self.raw_argument()?;
        }
        if delim.is_none()
            && !matches!(
                base,
                "cases"
                    | "aligned"
                    | "align"
                    | "split"
                    | "gather"
                    | "gathered"
                    | "equation"
                    | "eqnarray"
                    | "multline"
            )
        {
            return Err(format!("desteklenmeyen ortam: {env}"));
        }
        let rows = self.rows(env)?;
        Ok(if let Some(delim) = delim {
            let columns = rows.iter().map(Vec::len).max().unwrap_or(1);
            if rows
                .len()
                .checked_mul(columns)
                .is_none_or(|n| n > MAX_MATRIX_CELLS)
            {
                return Err("matris çok büyük".into());
            }
            let body = rows
                .iter()
                .map(|r| {
                    (0..columns)
                        .map(|i| non_empty(r.get(i).cloned().unwrap_or_default()))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .collect::<Vec<_>>()
                .join("; ");
            format!("mat(delim: {delim}, {body})")
        } else if base == "cases" {
            let body = rows
                .iter()
                .map(|r| non_empty(r.join(" & ")))
                .collect::<Vec<_>>()
                .join(", ");
            format!("cases({body})")
        } else {
            rows.iter()
                .map(|r| r.join(" & "))
                .collect::<Vec<_>>()
                .join(" \\ ")
        })
    }
}

fn non_empty(s: String) -> String {
    if s.trim().is_empty() {
        "\"\"".into()
    } else {
        s
    }
}

/// LaTeX formülünü Typst matematik gövdesine çevirir; çevrilemiyorsa nedenini döndürür.
pub fn convert(src: &str) -> Res {
    if src.len() > MAX_LEN {
        return Err("formül çok uzun".into());
    }
    let mut p = Parser {
        toks: tokenize(src),
        pos: 0,
        depth: 0,
    };
    let out = p.seq(Stop::End)?;
    if out.trim().is_empty() {
        return Err("boş formül".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::convert;

    #[test]
    fn common_commands_translate() {
        for (tex, want) in [
            (r"\frac{a}{b}", "frac(a, b)"),
            (r"\sqrt{x}", "sqrt(x)"),
            (r"\sqrt[3]{x}", "root(3, x)"),
            (r"x_i^2", "x_(i)^(2)"),
            (r"\sum_{i=1}^{n} i", "∑_(i = 1)^(n) i"),
            (r"\int_0^\infty", "∫_(0)^(∞)"),
            (r"\alpha \le \Omega", "α ≤ Ω"),
            (
                r"\mathbb{R} \mathbf{v} \mathrm{d}",
                "bb(R) bold(upright(v)) upright(d)",
            ),
            (r"\text{eğer } x > 0", "\"eğer \" x > 0"),
            (r"a \to b \implies c", "a → b ⟹ c"),
            (r"\left( \frac12 \right)", "lr(\\( frac(1, 2) \\))"),
            (
                r"\begin{pmatrix} 1 & 0 \\ 0 & 1 \end{pmatrix}",
                "mat(delim: \"(\", 1, 0; 0, 1)",
            ),
            (
                r"\begin{cases} x & x>0 \\ -x \end{cases}",
                "cases(x & x > 0, - x)",
            ),
            (
                r"\begin{aligned} a &= b \\ c &= d \end{aligned}",
                "a & = b \\ c & = d",
            ),
        ] {
            let got = convert(tex).unwrap_or_else(|e| panic!("{tex}: {e}"));
            assert!(got.contains(want), "{tex}: {got} içinde {want} yok");
        }
    }

    #[test]
    fn unsupported_or_broken_is_error_not_panic() {
        for tex in [
            r"\newcommand{\x}{1}",
            r"\frac{a}",
            "{{{{",
            "}}}",
            r"\left( x",
            r"\begin{pmatrix} 1",
            r"x^",
            "\\",
        ] {
            assert!(convert(tex).is_err(), "{tex:?} hata vermeliydi");
        }
        assert!(convert(&"{".repeat(5000)).is_err());
        assert!(convert(&r"\sqrt".repeat(1500)).is_err());
        assert!(convert(&"a".repeat(20_000)).is_err());
    }

    #[test]
    fn typst_code_cannot_pass_through() {
        for tex in ["#panic()", "$ x", "a // b", "/* */ x", "`raw`", "@ref <l>"] {
            let got = convert(tex).unwrap_or_default();
            let mut chars = got.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    chars.next();
                } else {
                    assert!(!"#$/`@\"".contains(c), "{tex}: kaçışsız {c} ({got})");
                }
            }
        }
    }

    #[test]
    fn oversized_matrix_is_rejected() {
        let wide_row = "&".repeat(64);
        let tail_rows = ["x"; 63].join(r"\\");
        let over = format!(r"\begin{{matrix}}{wide_row}\\{tail_rows}\end{{matrix}}");
        assert!(over.len() <= super::MAX_LEN);
        assert_eq!(convert(&over), Err("matris çok büyük".into()));

        let over_array = format!(r"\begin{{array}}{{c}}{wide_row}\\{tail_rows}\end{{array}}");
        assert!(over_array.len() <= super::MAX_LEN);
        assert_eq!(convert(&over_array), Err("matris çok büyük".into()));

        let ok_row = "&".repeat(63);
        let ok = format!(r"\begin{{matrix}}{ok_row}\\{tail_rows}\end{{matrix}}");
        assert!(convert(&ok).is_ok());
    }
}
