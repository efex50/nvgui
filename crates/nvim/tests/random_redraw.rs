//! Tohumlu rastgele redraw akışı: ayrıştırıcı → grid modeli → surface tablosu → sahne → isabet
//! testi. Olaylar geçerli ya da bozuk, herhangi bir sırada gelir; panik olmamalı ve durum tutarlı
//! kalmalı. Başarısızlıkta yazılan tohum aynı akışı yeniden üretir.

use std::collections::HashMap;

use nvgui_core::build::{SceneInput, build_scene};
use nvgui_core::geometry::{Point, Size};
use nvgui_core::grid::Grids;
use nvgui_core::hit::hit_test;
use nvgui_core::id::{BufId, GridId, ImageKey, PartId, WinId};
use nvgui_core::input::InputTarget;
use nvgui_core::surface::{SurfaceKind, SurfaceState};
use nvgui_core::table::SurfaceTable;
use nvgui_core::viewport::ViewportState;
use nvgui_nvim::RedrawParser;
use rmpv::Value;

const SEEDS: u64 = 300;
const STEPS: usize = 400;

/// xorshift64*: bağımlılıksız ve belirlenimci.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }

    /// Çoğunlukla küçük, arada sınır değeri ya da yanlış tür.
    fn num(&mut self, small: u64) -> Value {
        if self.chance(92) {
            return Value::from(self.below(small));
        }
        match self.below(8) {
            0 => Value::from(u32::MAX),
            1 => Value::from(u64::MAX),
            2 => Value::from(-1i64),
            3 => Value::from(i64::MIN),
            4 => Value::F64(f64::NAN),
            5 => Value::Nil,
            6 => Value::from(1u64 << 20),
            _ => Value::from("x"),
        }
    }

    fn grid(&mut self) -> Value {
        if self.chance(95) {
            Value::from(self.below(7))
        } else {
            self.num(7)
        }
    }

    fn win(&mut self) -> Value {
        let mut data = Vec::new();
        let id = 1000 + self.below(6);
        rmpv::encode::write_value(&mut data, &Value::from(id)).expect("win");
        Value::Ext(if self.chance(97) { 1 } else { 2 }, data)
    }

    fn text(&mut self) -> Value {
        Value::from(self.pick(&[
            "a",
            " ",
            "",
            "漢",
            "😀",
            "e\u{301}",
            "👨‍👩‍👧",
            "─",
            "█",
            "ﷺ",
            "\u{0}",
            "\t",
        ]))
    }
}

fn event(rng: &mut Rng) -> (&'static str, Vec<Value>) {
    let kind = rng.below(100);
    match kind {
        0..=9 => ("grid_resize", vec![rng.grid(), rng.num(90), rng.num(40)]),
        10..=27 => {
            let cells = (0..rng.below(6))
                .map(|_| {
                    let mut cell = vec![rng.text()];
                    if rng.chance(60) {
                        cell.push(rng.num(8));
                        if rng.chance(40) {
                            cell.push(rng.num(100));
                        }
                    }
                    Value::Array(cell)
                })
                .collect();
            (
                "grid_line",
                vec![rng.grid(), rng.num(40), rng.num(90), Value::Array(cells)],
            )
        }
        28..=33 => {
            let rows = rng.below(81) as i64 - 40;
            let mut args = vec![
                rng.grid(),
                rng.num(20),
                rng.num(41),
                rng.num(40),
                rng.num(91),
            ];
            args.push(if rng.chance(95) {
                Value::from(rows)
            } else {
                rng.num(9)
            });
            args.push(Value::from(0));
            ("grid_scroll", args)
        }
        34..=36 => ("grid_clear", vec![rng.grid()]),
        37..=42 => ("grid_destroy", vec![rng.grid()]),
        43..=49 => (
            "grid_cursor_goto",
            vec![rng.grid(), rng.num(40), rng.num(90)],
        ),
        50..=58 => (
            "win_pos",
            vec![
                rng.grid(),
                rng.win(),
                rng.num(40),
                rng.num(90),
                rng.num(90),
                rng.num(40),
            ],
        ),
        59..=67 => {
            let anchor = Value::from(rng.pick(&["NW", "NE", "SW", "SE", "??"]));
            let mut args = vec![
                rng.grid(),
                rng.win(),
                anchor,
                rng.grid(),
                rng.num(50),
                rng.num(100),
                Value::from(rng.chance(50)),
                rng.num(300),
                rng.num(50),
            ];
            // Eski Neovim ekran konumunu göndermez.
            if rng.chance(60) {
                args.push(rng.num(60));
                args.push(rng.num(120));
            }
            ("win_float_pos", args)
        }
        68..=70 => (
            "win_viewport_margins",
            vec![
                rng.grid(),
                rng.win(),
                rng.num(3),
                rng.num(3),
                rng.num(3),
                rng.num(3),
            ],
        ),
        71..=72 => (
            "msg_set_pos",
            vec![
                rng.grid(),
                rng.num(40),
                Value::from(false),
                Value::from(" "),
                rng.num(300),
                rng.num(50),
            ],
        ),
        73..=77 => ("win_hide", vec![rng.grid()]),
        78..=82 => ("win_close", vec![rng.grid()]),
        83 => (
            "default_colors_set",
            vec![
                rng.num(1 << 24),
                rng.num(1 << 24),
                rng.num(1 << 24),
                Value::from(0),
                Value::from(0),
            ],
        ),
        84..=85 => {
            let attrs = vec![
                (Value::from("foreground"), rng.num(1 << 24)),
                (Value::from("reverse"), Value::from(rng.chance(30))),
                (Value::from("undercurl"), Value::from(rng.chance(30))),
            ];
            ("hl_attr_define", vec![rng.num(8), Value::Map(attrs)])
        }
        86 => {
            let mode = Value::Map(vec![
                (
                    Value::from("cursor_shape"),
                    Value::from(rng.pick(&["block", "horizontal", "vertical", "?"])),
                ),
                (Value::from("cell_percentage"), rng.num(200)),
                (Value::from("attr_id"), rng.num(8)),
            ]);
            (
                "mode_info_set",
                vec![Value::from(rng.chance(90)), Value::Array(vec![mode])],
            )
        }
        87 => ("mode_change", vec![Value::from("normal"), rng.num(4)]),
        88 => ("busy_start", vec![]),
        89 => ("busy_stop", vec![]),
        90 => ("set_title", vec![rng.text()]),
        91 => ("bilinmeyen_olay", vec![rng.num(3)]),
        _ => ("flush", vec![]),
    }
}

/// Lua köprüsünün tabloya yaptıkları; redraw ile arasında sıra garantisi yoktur.
fn mutate_table(rng: &mut Rng, table: &mut SurfaceTable, sizes: &mut HashMap<ImageKey, Size>) {
    let win = WinId(1000 + rng.below(6) as i64);
    let buf = BufId(rng.below(5) as i64);
    match rng.below(8) {
        0 | 1 => table.set_win_buf(win, buf),
        2 => {
            table.win_closed(win);
        }
        3 => {
            table.buf_wiped(buf);
        }
        4 => {
            let kind = rng.pick(&[SurfaceKind::Canvas, SurfaceKind::Wayland]);
            let surface = table.allocate(kind, buf);
            let size = Size {
                width: rng.below(3000) as u32,
                height: rng.below(2000) as u32,
            };
            let part = PartId(0);
            sizes.insert(
                ImageKey {
                    owner: surface,
                    part,
                },
                size,
            );
        }
        5 => {
            if let Some(surface) = table.surface_for_buf(buf) {
                let state = rng.pick(&[0, 1, 2, 3]);
                let state = match state {
                    0 => SurfaceState::Ready,
                    1 => SurfaceState::Suspended,
                    2 => SurfaceState::Disconnected,
                    _ => SurfaceState::Closing,
                };
                // Geçersiz geçiş hata döner, panik değil.
                let _ = table.transition(surface, state);
            }
        }
        6 => table.focus_window(win),
        _ => {
            let value = |rng: &mut Rng| rng.pick(&[0.0, 1.0, -5.0, 1e9, f32::NAN, f32::INFINITY]);
            let scroll = Point {
                x: value(rng),
                y: value(rng),
            };
            table.set_viewport(win, ViewportState::new(scroll, value(rng)));
        }
    }
}

fn check(grids: &Grids, table: &SurfaceTable, sizes: &HashMap<ImageKey, Size>, rng: &mut Rng) {
    for (id, grid) in &grids.grids {
        let cells = u64::from(grid.width) * u64::from(grid.height);
        assert_eq!(grid.cells.len() as u64, cells, "{id:?}");
        assert!(
            grid.width <= 1 << 20 && grid.height <= 1 << 20,
            "{id:?} {}x{}: boş alanlı dev grid çizimi dondurur",
            grid.width,
            grid.height
        );
    }
    if let Some(root) = grids.placements.get(&GridId(1)) {
        assert_eq!(
            (root.row, root.col, root.z, root.floating),
            (0, 0, 0, false)
        );
    }
    if let Some(id) = grids.cursor.grid {
        assert!(grids.grids.contains_key(&id), "imleç yok olan grid'de");
    }
    let cell = Size {
        width: 9,
        height: 18,
    };
    let output = Size {
        width: rng.pick(&[0, 1, 20, 800, 3840]),
        height: rng.pick(&[0, 1, 18, 600, 2160]),
    };
    let passthrough = grids
        .placements
        .values()
        .filter_map(|p| table.surface_for_win(p.win?))
        .map(|s| s.id)
        .min_by_key(|id| id.0);
    let parts = passthrough
        .map(|id| {
            let rect = nvgui_core::geometry::Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            };
            HashMap::from([(id, vec![(PartId(0), rect)])])
        })
        .unwrap_or_default();
    let scene = build_scene(&SceneInput {
        grids,
        table,
        embeds: &nvgui_core::embed::Embeds::new(),
        cell,
        output,
        parts: &parts,
        image_sizes: sizes,
        passthrough,
    });
    let mut last = (i32::MIN, 0);
    for node in &scene.nodes {
        assert!((node.z, node.order) >= last, "sahne sıralı değil");
        last = (node.z, node.order);
        let c = node.clip;
        assert!(
            c.x >= 0.0
                && c.y >= 0.0
                && c.x + c.width <= output.width as f32 + 0.5
                && c.y + c.height <= output.height as f32 + 0.5,
            "kırpma çıktının dışında: {c:?} {output:?}"
        );
    }
    let point = Point {
        x: rng.below(4000) as f32 - 100.0,
        y: rng.below(2300) as f32 - 100.0,
    };
    if let Some(hit) = hit_test(&scene, grids, cell, point)
        && let InputTarget::Grid(id) = hit.target
    {
        assert!(grids.grids.contains_key(&id));
    }
}

fn run(seed: u64) {
    let mut rng = Rng::new(seed);
    let mut parser = RedrawParser::new();
    let mut grids = Grids::default();
    let mut table = SurfaceTable::new();
    let mut sizes = HashMap::new();
    for _ in 0..STEPS {
        let (name, args) = event(&mut rng);
        let mut args = args;
        // Eksik bağımsız değişkenli (kesik) olay.
        if rng.chance(3) {
            args.truncate(rng.below(args.len() as u64 + 1) as usize);
        }
        let batch = Value::Array(vec![Value::from(name), Value::Array(args)]);
        for op in parser.parse_redraw(&[batch]) {
            grids.apply(&op);
        }
        if rng.chance(15) {
            mutate_table(&mut rng, &mut table, &mut sizes);
        }
        if rng.chance(20) {
            check(&grids, &table, &sizes, &mut rng);
        }
    }
    check(&grids, &table, &sizes, &mut rng);
}

#[test]
fn random_redraw_streams_never_panic_and_stay_consistent() {
    let only = std::env::var("NVGUI_REDRAW_SEED")
        .ok()
        .and_then(|s| s.parse().ok());
    let seeds = only.map_or(1..SEEDS + 1, |s| s..s + 1);
    for seed in seeds {
        let result = std::panic::catch_unwind(|| run(seed));
        assert!(
            result.is_ok(),
            "tohum {seed} başarısız (NVGUI_REDRAW_SEED={seed} ile yinele)"
        );
    }
}
