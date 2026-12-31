//! Hücreye gömülü yüzey işaretleri (`U+10EEEE` + 4 birleşen aksan), dikdörtgen
//! birleştirme tarayıcısı ve uygulama buffer'ı -> yüzey kayıt tablosu.

use crate::geometry::Size;
use crate::grid::Grid;
use crate::id::BufId;
use std::collections::HashMap;

pub const MARK_PREFIX: char = '\u{10EEEE}';
pub const DIACRITIC_BASE: u32 = 0x0300;
pub const DIACRITIC_COUNT: u32 = 112;
pub const MAX_ID: u8 = 111;
pub const MAX_ROWS: u32 = 112;
pub const MAX_COLS: u32 = 2000;

/// Tek hücreden çözülen gömme işareti.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Mark {
    pub id: u8,
    pub row: u32,
    pub col: u32,
}

/// Aynı id'ye ait, hem ızgarada hem yüzey içi koordinatta bitişik hücre dikdörtgeni.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub id: u8,
    pub grid_row: u32,
    pub grid_col: u32,
    pub height: u32,
    pub width: u32,
    pub src_row: u32,
    pub src_col: u32,
}

/// Uygulama içi gömülü yüzey tanımı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmbedSpec {
    pub source: BufId,
    pub rows: u32,
    pub cols: u32,
}

/// `(app BufId, id) -> EmbedSpec` tablosu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Embeds {
    by_app: HashMap<BufId, HashMap<u8, EmbedSpec>>,
}

pub fn is_valid_id(id: u8) -> bool {
    (1..=MAX_ID).contains(&id)
}

pub fn is_valid_spec(id: u8, rows: u32, cols: u32) -> bool {
    is_valid_id(id) && (1..=MAX_ROWS).contains(&rows) && (1..=MAX_COLS).contains(&cols)
}

/// `U+10EEEE` ile başlayan hücre yer tutucusu mu? (Bozuk olsa bile yazısı çizilmez.)
pub fn is_placeholder(text: &str) -> bool {
    text.starts_with(MARK_PREFIX)
}

fn decode_diacritic(ch: char) -> Option<u32> {
    let n = (ch as u32).checked_sub(DIACRITIC_BASE)?;
    (n < DIACRITIC_COUNT).then_some(n)
}

/// 5 kod noktalı gömme işaretini çözer; biçim veya aralık bozuksa `None`.
pub fn parse(text: &str) -> Option<Mark> {
    let mut chars = text.chars();
    if chars.next()? != MARK_PREFIX {
        return None;
    }
    let id = decode_diacritic(chars.next()?)?;
    let row = decode_diacritic(chars.next()?)?;
    let col_hi = decode_diacritic(chars.next()?)?;
    let col_lo = decode_diacritic(chars.next()?)?;
    if chars.next().is_some() || id == 0 {
        return None;
    }
    Some(Mark {
        id: id as u8,
        row,
        col: col_hi * DIACRITIC_COUNT + col_lo,
    })
}

/// Testler ve doğrulama için gömme işareti üretir.
pub fn encode(id: u8, row: u32, col: u32) -> Option<String> {
    let col_hi = col / DIACRITIC_COUNT;
    let col_lo = col % DIACRITIC_COUNT;
    if !is_valid_id(id) || row >= DIACRITIC_COUNT || col_hi >= DIACRITIC_COUNT {
        return None;
    }
    let mut out = String::with_capacity(12);
    out.push(MARK_PREFIX);
    for n in [u32::from(id), row, col_hi, col_lo] {
        out.push(char::from_u32(DIACRITIC_BASE + n)?);
    }
    Some(out)
}

fn can_extend_horizontal(run: &Run, grid_col: u32, mark: Mark) -> bool {
    run.id == mark.id
        && run.grid_col.checked_add(run.width) == Some(grid_col)
        && run.src_row == mark.row
        && run.src_col.checked_add(run.width) == Some(mark.col)
}

fn can_merge_vertical(upper: &Run, lower: &Run) -> bool {
    upper.id == lower.id
        && upper.grid_col == lower.grid_col
        && upper.width == lower.width
        && upper.src_col == lower.src_col
        && upper.grid_row.checked_add(upper.height) == Some(lower.grid_row)
        && upper.src_row.checked_add(upper.height) == Some(lower.src_row)
}

/// Izgaradaki işaretleri önce yatay sonra dikey birleştirir.
pub fn scan(grid: &Grid) -> Vec<Run> {
    let mut out = Vec::new();
    scan_into(grid, &mut out);
    out
}

/// `out` tamponunu yeniden kullanarak ızgaradaki işaret dikdörtgenlerini üretir.
pub fn scan_into(grid: &Grid, out: &mut Vec<Run>) {
    out.clear();
    if grid.width == 0 || grid.height == 0 || grid.cells.is_empty() {
        return;
    }
    let width = grid.width as usize;
    let mut active: Vec<Run> = Vec::new();
    let mut row_runs: Vec<Run> = Vec::new();
    let mut next_active: Vec<Run> = Vec::new();

    for row in 0..grid.height {
        let Some(row_start) = (row as usize).checked_mul(width) else {
            break;
        };
        if row_start >= grid.cells.len() {
            break;
        }
        row_runs.clear();
        let mut current: Option<Run> = None;

        for col in 0..grid.width {
            let Some(cell) = row_start
                .checked_add(col as usize)
                .and_then(|i| grid.cells.get(i))
            else {
                break;
            };
            if let Some(mark) = parse(&cell.text) {
                match current.as_mut() {
                    Some(run) if can_extend_horizontal(run, col, mark) => {
                        run.width = run.width.saturating_add(1);
                    }
                    _ => {
                        if let Some(prev) = current.replace(Run {
                            id: mark.id,
                            grid_row: row,
                            grid_col: col,
                            height: 1,
                            width: 1,
                            src_row: mark.row,
                            src_col: mark.col,
                        }) {
                            row_runs.push(prev);
                        }
                    }
                }
            } else if let Some(prev) = current.take() {
                row_runs.push(prev);
            }
        }
        if let Some(prev) = current.take() {
            row_runs.push(prev);
        }

        // Aktif ve yeni satır parçaları grid_col'a göre sıralı ve ayrık olduğu için iki işaretçiyle birleşir.
        next_active.clear();
        let mut ai = 0;
        for hrun in row_runs.drain(..) {
            while ai < active.len() && active[ai].grid_col < hrun.grid_col {
                out.push(active[ai]);
                ai += 1;
            }
            if ai < active.len() && can_merge_vertical(&active[ai], &hrun) {
                let mut merged = active[ai];
                merged.height = merged.height.saturating_add(1);
                next_active.push(merged);
                ai += 1;
            } else {
                next_active.push(hrun);
            }
        }
        out.extend(active.drain(ai..));
        std::mem::swap(&mut active, &mut next_active);
    }

    out.extend(active);
}

impl Embeds {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.by_app.is_empty()
    }

    pub fn has_app(&self, app: BufId) -> bool {
        self.by_app.contains_key(&app)
    }

    pub fn get(&self, app: BufId, id: u8) -> Option<EmbedSpec> {
        self.by_app.get(&app)?.get(&id).copied()
    }

    /// Geçerli kaydı ekler veya günceller; sınır dışıysa `false` döner.
    pub fn set(&mut self, app: BufId, id: u8, spec: EmbedSpec) -> bool {
        if !is_valid_spec(id, spec.rows, spec.cols) {
            return false;
        }
        self.by_app.entry(app).or_default().insert(id, spec);
        true
    }

    pub fn remove(&mut self, app: BufId, id: u8) -> bool {
        let Some(entries) = self.by_app.get_mut(&app) else {
            return false;
        };
        let removed = entries.remove(&id).is_some();
        if entries.is_empty() {
            self.by_app.remove(&app);
        }
        removed
    }

    /// Silinen buffer uygulama ya da kaynak ise ilgili tüm kayıtları düşürür.
    pub fn buf_wiped(&mut self, buf: BufId) -> bool {
        let mut changed = self.by_app.remove(&buf).is_some();
        self.by_app.retain(|_, entries| {
            let before = entries.len();
            entries.retain(|_, spec| spec.source != buf);
            if entries.len() != before {
                changed = true;
            }
            !entries.is_empty()
        });
        changed
    }

    /// Kaynağın kayıtlı tüm yerleşimleri arasında en büyük piksel boyutunu döner.
    pub fn max_size_for_source(&self, source: BufId, cell: Size) -> Option<Size> {
        if self.by_app.is_empty() || cell.width == 0 || cell.height == 0 {
            return None;
        }
        let mut max_size: Option<Size> = None;
        for entries in self.by_app.values() {
            for spec in entries.values() {
                if spec.source != source {
                    continue;
                }
                let px = Size {
                    width: spec.cols.saturating_mul(cell.width),
                    height: spec.rows.saturating_mul(cell.height),
                };
                if px.width == 0 || px.height == 0 {
                    continue;
                }
                max_size = Some(match max_size {
                    Some(prev) => Size {
                        width: prev.width.max(px.width),
                        height: prev.height.max(px.height),
                    },
                    None => px,
                });
            }
        }
        max_size
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::GridCell;

    fn make_grid(width: u32, height: u32) -> Grid {
        Grid {
            width,
            height,
            cells: (0..(width * height) as usize)
                .map(|_| GridCell {
                    text: " ".to_owned(),
                    hl: 0,
                })
                .collect(),
            revision: 1,
        }
    }

    fn put_mark(grid: &mut Grid, r: u32, c: u32, id: u8, src_r: u32, src_c: u32) {
        let idx = (r * grid.width + c) as usize;
        grid.cells[idx].text = encode(id, src_r, src_c).expect("geçerli işaret");
    }

    #[test]
    fn parse_valid_and_boundary_marks() {
        let min = encode(1, 0, 0).expect("min");
        assert_eq!(
            parse(&min),
            Some(Mark {
                id: 1,
                row: 0,
                col: 0
            })
        );
        let wide_col = encode(111, 111, 1999).expect("max");
        assert_eq!(
            parse(&wide_col),
            Some(Mark {
                id: 111,
                row: 111,
                col: 1999
            })
        );
        let mid_col = encode(7, 3, 112 * 2 + 5).expect("mid");
        assert_eq!(
            parse(&mid_col),
            Some(Mark {
                id: 7,
                row: 3,
                col: 229
            })
        );
        assert!(is_placeholder(&min));
    }

    #[test]
    fn parse_rejects_malformed_marks() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("a"), None);
        assert_eq!(parse("\u{10EEEE}"), None);
        assert_eq!(parse("\u{10EEEE}\u{0301}\u{0300}\u{0300}"), None);
        // Fazla kod noktası.
        assert_eq!(parse("\u{10EEEE}\u{0301}\u{0300}\u{0300}\u{0300}x"), None);
        // id = 0 geçersiz.
        assert_eq!(parse("\u{10EEEE}\u{0300}\u{0300}\u{0300}\u{0300}"), None);
        // id = 112 (aralık dışı).
        assert_eq!(parse("\u{10EEEE}\u{0370}\u{0300}\u{0300}\u{0300}"), None);
        // Satır aksanı 0x0300 altında.
        assert_eq!(parse("\u{10EEEE}\u{0301}\u{02FF}\u{0300}\u{0300}"), None);
        // Sütun mod 112 üst sınırı aşılmış.
        assert_eq!(parse("\u{10EEEE}\u{0301}\u{0300}\u{0300}\u{0370}"), None);
        assert!(is_placeholder("\u{10EEEE}bozuk"));
        assert!(!is_placeholder("x"));
    }

    #[test]
    fn scan_merges_contiguous_rect_and_respects_source_coords() {
        let mut g = make_grid(6, 4);
        for r in 0..3 {
            for c in 0..4 {
                put_mark(&mut g, r, c + 1, 2, r, c);
            }
        }
        assert_eq!(
            scan(&g),
            vec![Run {
                id: 2,
                grid_row: 0,
                grid_col: 1,
                height: 3,
                width: 4,
                src_row: 0,
                src_col: 0,
            }]
        );

        // Yüzey içi sütunda atlama varsa yatayda birleşmez.
        put_mark(&mut g, 3, 0, 2, 0, 0);
        put_mark(&mut g, 3, 1, 2, 0, 2);
        let runs = scan(&g);
        assert!(runs.contains(&Run {
            id: 2,
            grid_row: 3,
            grid_col: 0,
            height: 1,
            width: 1,
            src_row: 0,
            src_col: 0,
        }));
        assert!(runs.contains(&Run {
            id: 2,
            grid_row: 3,
            grid_col: 1,
            height: 1,
            width: 1,
            src_row: 0,
            src_col: 2,
        }));

        // Yüzey içi satırda atlama varsa dikeyde birleşmez.
        let mut g2 = make_grid(3, 2);
        for c in 0..3 {
            put_mark(&mut g2, 0, c, 1, 0, c);
            put_mark(&mut g2, 1, c, 1, 2, c);
        }
        assert_eq!(
            scan(&g2),
            vec![
                Run {
                    id: 1,
                    grid_row: 0,
                    grid_col: 0,
                    height: 1,
                    width: 3,
                    src_row: 0,
                    src_col: 0,
                },
                Run {
                    id: 1,
                    grid_row: 1,
                    grid_col: 0,
                    height: 1,
                    width: 3,
                    src_row: 2,
                    src_col: 0,
                },
            ]
        );
    }

    #[test]
    fn scan_splits_around_covering_menu_and_handles_partial_scroll() {
        let mut g = make_grid(6, 4);
        for r in 0..4 {
            for c in 0..6 {
                put_mark(&mut g, r, c, 5, r + 2, c + 1);
            }
        }
        // Ortayı menü örtsün: satır 1..3, sütun 2..4.
        for r in 1..3 {
            for c in 2..4 {
                g.cells[(r * g.width + c) as usize].text = "M".to_owned();
            }
        }
        assert_eq!(
            scan(&g),
            vec![
                Run {
                    id: 5,
                    grid_row: 0,
                    grid_col: 0,
                    height: 1,
                    width: 6,
                    src_row: 2,
                    src_col: 1,
                },
                Run {
                    id: 5,
                    grid_row: 1,
                    grid_col: 0,
                    height: 2,
                    width: 2,
                    src_row: 3,
                    src_col: 1,
                },
                Run {
                    id: 5,
                    grid_row: 1,
                    grid_col: 4,
                    height: 2,
                    width: 2,
                    src_row: 3,
                    src_col: 5,
                },
                Run {
                    id: 5,
                    grid_row: 3,
                    grid_col: 0,
                    height: 1,
                    width: 6,
                    src_row: 5,
                    src_col: 1,
                },
            ]
        );
    }

    #[test]
    fn embeds_table_validates_and_cleans_up_on_buf_wiped() {
        let mut embeds = Embeds::new();
        assert!(embeds.is_empty());
        assert!(!embeds.set(
            BufId(1),
            0,
            EmbedSpec {
                source: BufId(10),
                rows: 2,
                cols: 3,
            }
        ));
        assert!(!embeds.set(
            BufId(1),
            1,
            EmbedSpec {
                source: BufId(10),
                rows: 113,
                cols: 3,
            }
        ));
        assert!(!embeds.set(
            BufId(1),
            1,
            EmbedSpec {
                source: BufId(10),
                rows: 2,
                cols: 2001,
            }
        ));
        assert!(embeds.set(
            BufId(1),
            1,
            EmbedSpec {
                source: BufId(10),
                rows: 4,
                cols: 6,
            }
        ));
        assert!(embeds.set(
            BufId(2),
            1,
            EmbedSpec {
                source: BufId(10),
                rows: 8,
                cols: 3,
            }
        ));
        assert_eq!(
            embeds.max_size_for_source(
                BufId(10),
                Size {
                    width: 10,
                    height: 20
                }
            ),
            Some(Size {
                width: 60,
                height: 160
            })
        );
        assert!(embeds.has_app(BufId(1)));
        assert!(embeds.buf_wiped(BufId(1)));
        assert!(!embeds.has_app(BufId(1)));
        assert!(embeds.has_app(BufId(2)));
        assert!(embeds.buf_wiped(BufId(10)));
        assert!(embeds.is_empty());
        assert!(!embeds.remove(BufId(2), 1));
    }
}
