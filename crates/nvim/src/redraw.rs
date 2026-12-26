//! Neovim `redraw` bildirimi ayrıştırıcısı.
//!
//! Bozuk veya bilinmeyen olaylar panik üretmez; `tracing::debug!` ile loglanıp atlanır.

use nvgui_core::{
    grid::Margins,
    id::{GridId, WinId},
    ui::{Cell, CursorShape, HlAttr, ModeInfo, UiOp},
};
use rmpv::Value;
use std::collections::HashMap;
use std::io::Cursor;

/// Neovim `api_info().types.Window.id`.
const NVIM_EXT_WINDOW: i8 = 1;
const DEFAULT_FLOAT_ZINDEX: i32 = 50;
const DEFAULT_MSG_ZINDEX: i32 = 200;

/// Grid konumlarını tutarak `screen_row`/`screen_col` gelmeyen eski `win_float_pos`
/// olaylarında anchor tabanlı konumu hesaplar.
#[derive(Debug, Default)]
pub struct RedrawParser {
    grid_positions: HashMap<GridId, (i64, i64)>,
    grid_sizes: HashMap<GridId, (u32, u32)>,
    next_order: u64,
}

impl RedrawParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn parse_redraw(&mut self, params: &[Value]) -> Vec<UiOp> {
        let mut ops = Vec::new();
        for batch in params {
            let Some(arr) = batch.as_array() else {
                tracing::debug!(?batch, "redraw batch is not an array");
                continue;
            };
            let Some(name) = arr.first().and_then(Value::as_str) else {
                tracing::debug!(?batch, "redraw batch missing event name");
                continue;
            };
            for call in &arr[1..] {
                let Some(args) = call.as_array() else {
                    tracing::debug!(event = name, ?call, "redraw event args not an array");
                    continue;
                };
                if let Some(op) = self.parse_event(name, args) {
                    ops.push(op);
                }
            }
        }
        ops
    }

    fn parse_event(&mut self, name: &str, args: &[Value]) -> Option<UiOp> {
        let op = match name {
            "grid_resize" => self.parse_grid_resize(args),
            "grid_line" => parse_grid_line(args),
            "grid_scroll" => parse_grid_scroll(args),
            "grid_clear" => parse_grid_id(args).map(UiOp::GridClear),
            "grid_destroy" => {
                let grid = parse_grid_id(args)?;
                self.grid_positions.remove(&grid);
                self.grid_sizes.remove(&grid);
                Some(UiOp::GridDestroy(grid))
            }
            "grid_cursor_goto" => parse_cursor_goto(args),
            "win_pos" => self.parse_win_pos(args),
            "win_float_pos" => self.parse_win_float_pos(args),
            "win_viewport_margins" => parse_win_margins(args),
            "msg_set_pos" => self.parse_msg_set_pos(args),
            "win_hide" => parse_grid_id(args).map(UiOp::WinHide),
            "win_close" => {
                let grid = parse_grid_id(args)?;
                self.grid_positions.remove(&grid);
                self.grid_sizes.remove(&grid);
                Some(UiOp::WinClose(grid))
            }
            "default_colors_set" => parse_default_colors(args),
            "hl_attr_define" => parse_hl_attr(args),
            "mode_info_set" => parse_mode_info_set(args),
            "mode_change" => parse_mode_change(args),
            "busy_start" => Some(UiOp::BusyStart),
            "busy_stop" => Some(UiOp::BusyStop),
            "set_title" => args
                .first()
                .and_then(Value::as_str)
                .map(|s| UiOp::SetTitle(s.to_owned())),
            "flush" => Some(UiOp::Flush),
            other => {
                tracing::debug!(event = other, "skipping unknown redraw event");
                return None;
            }
        };

        if op.is_none() {
            tracing::debug!(event = name, ?args, "skipping malformed redraw event");
        }
        op
    }

    fn parse_grid_resize(&mut self, args: &[Value]) -> Option<UiOp> {
        let grid = as_grid_id(args.first()?)?;
        let width = as_u32(args.get(1)?)?;
        let height = as_u32(args.get(2)?)?;
        self.grid_sizes.insert(grid, (width, height));
        if grid == GridId(1) {
            self.grid_positions.entry(grid).or_insert((0, 0));
        }
        Some(UiOp::GridResize {
            grid,
            width,
            height,
        })
    }

    fn parse_win_pos(&mut self, args: &[Value]) -> Option<UiOp> {
        let grid = as_grid_id(args.first()?)?;
        let win = as_win_id(args.get(1)?)?;
        let row = as_u32(args.get(2)?)?;
        let col = as_u32(args.get(3)?)?;
        let width = as_u32(args.get(4)?)?;
        let height = as_u32(args.get(5)?)?;
        self.grid_positions
            .insert(grid, (i64::from(row), i64::from(col)));
        self.grid_sizes.insert(grid, (width, height));
        Some(UiOp::WinPos {
            grid,
            win,
            row,
            col,
            width,
            height,
        })
    }

    fn parse_win_float_pos(&mut self, args: &[Value]) -> Option<UiOp> {
        let grid = as_grid_id(args.first()?)?;
        let win = as_win_id(args.get(1)?)?;
        let anchor = args.get(2)?.as_str()?;
        let anchor_grid = as_grid_id(args.get(3)?)?;
        let anchor_row = as_finite_f64(args.get(4)?)?;
        let anchor_col = as_finite_f64(args.get(5)?)?;
        let mouse = args.get(6)?.as_bool()?;

        let z = match args.get(7) {
            Some(v) if !v.is_nil() => as_i32(v)?,
            _ => DEFAULT_FLOAT_ZINDEX,
        };
        let order = match args.get(8) {
            Some(v) if !v.is_nil() => {
                let compindex = as_u64(v)?;
                self.next_order = self.next_order.max(compindex.saturating_add(1));
                compindex
            }
            _ => {
                let fallback = self.next_order;
                self.next_order = self.next_order.saturating_add(1);
                fallback
            }
        };

        let screen_pos = match (args.get(9), args.get(10)) {
            (Some(r), Some(c)) if !r.is_nil() && !c.is_nil() => {
                let row = as_i64(r)?;
                let col = as_i64(c)?;
                Some((clamp_to_u32(row), clamp_to_u32(col)))
            }
            _ => None,
        };

        let (row, col) = match screen_pos {
            Some(pos) => pos,
            None => self.compute_anchor_pos(grid, anchor, anchor_grid, anchor_row, anchor_col)?,
        };

        self.grid_positions
            .insert(grid, (i64::from(row), i64::from(col)));
        Some(UiOp::WinFloatPos {
            grid,
            win,
            row,
            col,
            z,
            order,
            mouse,
        })
    }

    fn compute_anchor_pos(
        &self,
        grid: GridId,
        anchor: &str,
        anchor_grid: GridId,
        anchor_row: f64,
        anchor_col: f64,
    ) -> Option<(u32, u32)> {
        let (base_row, base_col) = self
            .grid_positions
            .get(&anchor_grid)
            .copied()
            .unwrap_or((0, 0));
        let (float_w, float_h) = self.grid_sizes.get(&grid).copied().unwrap_or((0, 0));

        let rel_row = anchor_row
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i64;
        let rel_col = anchor_col
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i64;

        let mut row = base_row.saturating_add(rel_row);
        let mut col = base_col.saturating_add(rel_col);

        match anchor {
            "NW" => {}
            "NE" => col = col.saturating_sub(i64::from(float_w)),
            "SW" => row = row.saturating_sub(i64::from(float_h)),
            "SE" => {
                row = row.saturating_sub(i64::from(float_h));
                col = col.saturating_sub(i64::from(float_w));
            }
            _ => return None,
        }

        if let Some(&(root_w, root_h)) = self.grid_sizes.get(&GridId(1)) {
            let max_row = (i64::from(root_h) - i64::from(float_h)).max(0);
            let max_col = (i64::from(root_w) - i64::from(float_w)).max(0);
            row = row.clamp(0, max_row);
            col = col.clamp(0, max_col);
        }

        Some((clamp_to_u32(row), clamp_to_u32(col)))
    }

    fn parse_msg_set_pos(&mut self, args: &[Value]) -> Option<UiOp> {
        let grid = as_grid_id(args.first()?)?;
        let row = as_u32(args.get(1)?)?;
        // args[2]: scrolled, args[3]: sep_char
        let z = match args.get(4) {
            Some(v) if !v.is_nil() => as_i32(v)?,
            _ => DEFAULT_MSG_ZINDEX,
        };
        let order = match args.get(5) {
            Some(v) if !v.is_nil() => {
                let compindex = as_u64(v)?;
                self.next_order = self.next_order.max(compindex.saturating_add(1));
                compindex
            }
            _ => {
                let fallback = self.next_order;
                self.next_order = self.next_order.saturating_add(1);
                fallback
            }
        };
        self.grid_positions.insert(grid, (i64::from(row), 0));
        Some(UiOp::MsgSetPos {
            grid,
            row,
            z,
            order,
        })
    }
}

/// Durumsuz kolaylık sarmalayıcısı. Ardışık `redraw` paketlerinde pencere konumlarını
/// korumak için [`RedrawParser`] kullanın.
pub fn parse_redraw(params: &[Value]) -> Vec<UiOp> {
    RedrawParser::new().parse_redraw(params)
}

fn parse_grid_id(args: &[Value]) -> Option<GridId> {
    as_grid_id(args.first()?)
}

fn parse_grid_line(args: &[Value]) -> Option<UiOp> {
    let grid = as_grid_id(args.first()?)?;
    let row = as_u32(args.get(1)?)?;
    let col = as_u32(args.get(2)?)?;
    let raw_cells = args.get(3)?.as_array()?;

    let mut cells = Vec::with_capacity(raw_cells.len());
    let mut last_hl = 0u64;
    for entry in raw_cells {
        let items = entry.as_array()?;
        let text = items.first()?.as_str()?.to_owned();
        let hl = if let Some(v) = items.get(1) {
            let parsed = as_u64(v)?;
            last_hl = parsed;
            parsed
        } else {
            last_hl
        };
        let repeat = if let Some(v) = items.get(2) {
            as_u32(v)?
        } else {
            1
        };
        cells.push(Cell { text, hl, repeat });
    }

    Some(UiOp::GridLine {
        grid,
        row,
        col,
        cells,
    })
}

fn parse_grid_scroll(args: &[Value]) -> Option<UiOp> {
    let grid = as_grid_id(args.first()?)?;
    let top = as_u32(args.get(1)?)?;
    let bottom = as_u32(args.get(2)?)?;
    let left = as_u32(args.get(3)?)?;
    let right = as_u32(args.get(4)?)?;
    let rows = as_i32(args.get(5)?)?;
    Some(UiOp::GridScroll {
        grid,
        top,
        bottom,
        left,
        right,
        rows,
    })
}

fn parse_cursor_goto(args: &[Value]) -> Option<UiOp> {
    let grid = as_grid_id(args.first()?)?;
    let row = as_u32(args.get(1)?)?;
    let col = as_u32(args.get(2)?)?;
    Some(UiOp::CursorGoto { grid, row, col })
}

fn parse_default_colors(args: &[Value]) -> Option<UiOp> {
    let fg = as_color_u32(args.first()?)?;
    let bg = as_color_u32(args.get(1)?)?;
    let sp = as_color_u32(args.get(2)?)?;
    Some(UiOp::DefaultColors { fg, bg, sp })
}

fn parse_hl_attr(args: &[Value]) -> Option<UiOp> {
    let id = as_u64(args.first()?)?;
    let entries = args.get(1)?.as_map()?;

    let mut attr = HlAttr::default();
    for (k, v) in entries {
        let Some(key) = k.as_str() else {
            continue;
        };
        match key {
            "foreground" => attr.fg = as_u32(v),
            "background" => attr.bg = as_u32(v),
            "special" => attr.sp = as_u32(v),
            "reverse" => attr.reverse = v.as_bool().unwrap_or(false),
            "bold" => attr.bold = v.as_bool().unwrap_or(false),
            "italic" => attr.italic = v.as_bool().unwrap_or(false),
            "underline" => attr.underline = v.as_bool().unwrap_or(false),
            "undercurl" => attr.undercurl = v.as_bool().unwrap_or(false),
            "strikethrough" => attr.strikethrough = v.as_bool().unwrap_or(false),
            _ => {}
        }
    }

    Some(UiOp::HlAttr { id, attr })
}

fn parse_mode_info_set(args: &[Value]) -> Option<UiOp> {
    let enabled = args.first()?.as_bool()?;
    let raw_modes = args.get(1)?.as_array()?;
    if !enabled {
        return Some(UiOp::ModeInfo(Vec::new()));
    }

    let mut modes = Vec::with_capacity(raw_modes.len());
    for entry in raw_modes {
        let entries = entry.as_map()?;
        let mut info = ModeInfo::default();
        for (k, v) in entries {
            let Some(key) = k.as_str() else {
                continue;
            };
            match key {
                "cursor_shape" => {
                    if let Some(shape) = v.as_str() {
                        info.shape = match shape {
                            "block" => CursorShape::Block,
                            "horizontal" => CursorShape::Horizontal,
                            "vertical" => CursorShape::Vertical,
                            other => {
                                tracing::debug!(shape = other, "unknown cursor_shape");
                                CursorShape::Block
                            }
                        };
                    }
                }
                "cell_percentage" => {
                    if let Some(pct) = as_u32(v) {
                        info.percentage = pct;
                    }
                }
                "attr_id" => {
                    if let Some(id) = as_u64(v) {
                        info.attr_id = id;
                    }
                }
                _ => {}
            }
        }
        modes.push(info);
    }

    Some(UiOp::ModeInfo(modes))
}

fn parse_mode_change(args: &[Value]) -> Option<UiOp> {
    let name = args.first()?.as_str()?.to_owned();
    let index = as_u32(args.get(1)?)?;
    Some(UiOp::ModeChange { name, index })
}

fn as_grid_id(v: &Value) -> Option<GridId> {
    as_u64(v).map(GridId)
}

fn as_win_id(v: &Value) -> Option<WinId> {
    let Value::Ext(ty, data) = v else {
        return None;
    };
    if *ty != NVIM_EXT_WINDOW {
        return None;
    }
    let mut cursor = Cursor::new(data.as_slice());
    let inner = rmpv::decode::read_value(&mut cursor).ok()?;
    if cursor.position() as usize != data.len() {
        return None;
    }
    as_i64(&inner).map(WinId)
}

fn as_u64(v: &Value) -> Option<u64> {
    v.as_u64()
}

/// `[grid, win, top, bottom, left, right]`
fn parse_win_margins(args: &[Value]) -> Option<UiOp> {
    Some(UiOp::WinMargins {
        grid: as_grid_id(args.first()?)?,
        margins: Margins {
            top: as_u32(args.get(2)?)?,
            bottom: as_u32(args.get(3)?)?,
            left: as_u32(args.get(4)?)?,
            right: as_u32(args.get(5)?)?,
        },
    })
}

fn as_u32(v: &Value) -> Option<u32> {
    u32::try_from(v.as_u64()?).ok()
}

fn as_i64(v: &Value) -> Option<i64> {
    v.as_i64()
}

fn as_i32(v: &Value) -> Option<i32> {
    i32::try_from(v.as_i64()?).ok()
}

fn as_color_u32(v: &Value) -> Option<u32> {
    let n = v.as_i64()?;
    if n == -1 {
        Some(0)
    } else {
        u32::try_from(n).ok()
    }
}

fn as_finite_f64(v: &Value) -> Option<f64> {
    let f = match v {
        Value::F32(f) => f64::from(*f),
        Value::F64(f) => *f,
        Value::Integer(i) => i
            .as_i64()
            .map(|n| n as f64)
            .or_else(|| i.as_u64().map(|n| n as f64))?,
        _ => return None,
    };
    f.is_finite().then_some(f)
}

fn clamp_to_u32(v: i64) -> u32 {
    v.clamp(0, i64::from(u32::MAX)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win_ext(id: i64) -> Value {
        let mut buf = Vec::new();
        rmpv::encode::write_value(&mut buf, &Value::from(id)).expect("encode win id");
        Value::Ext(NVIM_EXT_WINDOW, buf)
    }

    #[test]
    fn grid_line_resolves_hl_carry_and_repeat() {
        let params = vec![Value::from(vec![
            Value::from("grid_line"),
            Value::from(vec![
                Value::from(1u64),
                Value::from(2u64),
                Value::from(3u64),
                Value::from(vec![
                    Value::from(vec![Value::from("a"), Value::from(7u64)]),
                    Value::from(vec![Value::from("b")]),
                    Value::from(vec![Value::from("c"), Value::from(9u64), Value::from(4u64)]),
                    Value::from(vec![Value::from("d")]),
                    Value::from(vec![Value::from("")]),
                ]),
                Value::from(false),
            ]),
        ])];

        let ops = parse_redraw(&params);
        assert_eq!(
            ops,
            vec![UiOp::GridLine {
                grid: GridId(1),
                row: 2,
                col: 3,
                cells: vec![
                    Cell {
                        text: "a".into(),
                        hl: 7,
                        repeat: 1,
                    },
                    Cell {
                        text: "b".into(),
                        hl: 7,
                        repeat: 1,
                    },
                    Cell {
                        text: "c".into(),
                        hl: 9,
                        repeat: 4,
                    },
                    Cell {
                        text: "d".into(),
                        hl: 9,
                        repeat: 1,
                    },
                    Cell {
                        text: "".into(),
                        hl: 9,
                        repeat: 1,
                    },
                ],
            }]
        );
    }

    #[test]
    fn win_float_pos_uses_screen_coords_when_present() {
        let mut parser = RedrawParser::new();
        let params = vec![Value::from(vec![
            Value::from("win_float_pos"),
            Value::from(vec![
                Value::from(4u64),
                win_ext(1002),
                Value::from("NW"),
                Value::from(3u64),
                Value::from(2.0),
                Value::from(3.0),
                Value::from(true),
                Value::from(50i64),
                Value::from(7u64),
                Value::from(11i64),
                Value::from(22i64),
            ]),
        ])];

        assert_eq!(
            parser.parse_redraw(&params),
            vec![UiOp::WinFloatPos {
                grid: GridId(4),
                win: WinId(1002),
                row: 11,
                col: 22,
                z: 50,
                order: 7,
                mouse: true,
            }]
        );
    }

    #[test]
    fn win_float_pos_computes_anchor_without_screen_coords() {
        let mut parser = RedrawParser::new();
        let setup = vec![
            Value::from(vec![
                Value::from("grid_resize"),
                Value::from(vec![
                    Value::from(1u64),
                    Value::from(80u64),
                    Value::from(24u64),
                ]),
                Value::from(vec![
                    Value::from(4u64),
                    Value::from(10u64),
                    Value::from(4u64),
                ]),
            ]),
            Value::from(vec![
                Value::from("win_pos"),
                Value::from(vec![
                    Value::from(2u64),
                    win_ext(1000),
                    Value::from(5u64),
                    Value::from(20u64),
                    Value::from(30u64),
                    Value::from(15u64),
                ]),
            ]),
        ];
        parser.parse_redraw(&setup);

        // SE anchor at (8, 15) inside grid 2 (origin 5, 20) -> bottom-right at (13, 35)
        // Minus float size (4, 10) -> top-left at (9, 25).
        let float_ev = vec![Value::from(vec![
            Value::from("win_float_pos"),
            Value::from(vec![
                Value::from(4u64),
                win_ext(1001),
                Value::from("SE"),
                Value::from(2u64),
                Value::from(8.0),
                Value::from(15.0),
                Value::from(false),
                Value::from(60i64),
            ]),
        ])];
        assert_eq!(
            parser.parse_redraw(&float_ev),
            vec![UiOp::WinFloatPos {
                grid: GridId(4),
                win: WinId(1001),
                row: 9,
                col: 25,
                z: 60,
                order: 0,
                mouse: false,
            }]
        );
    }

    #[test]
    fn win_float_pos_clamps_to_root_grid() {
        let mut parser = RedrawParser::new();
        let setup = vec![Value::from(vec![
            Value::from("grid_resize"),
            Value::from(vec![
                Value::from(1u64),
                Value::from(40u64),
                Value::from(12u64),
            ]),
            Value::from(vec![
                Value::from(4u64),
                Value::from(10u64),
                Value::from(5u64),
            ]),
        ])];
        parser.parse_redraw(&setup);

        let float_ev = vec![Value::from(vec![
            Value::from("win_float_pos"),
            Value::from(vec![
                Value::from(4u64),
                win_ext(1001),
                Value::from("NW"),
                Value::from(1u64),
                Value::from(100.0),
                Value::from(100.0),
                Value::from(true),
            ]),
        ])];
        assert_eq!(
            parser.parse_redraw(&float_ev),
            vec![UiOp::WinFloatPos {
                grid: GridId(4),
                win: WinId(1001),
                row: 7,
                col: 30,
                z: 50,
                order: 0,
                mouse: true,
            }]
        );
    }

    #[test]
    fn parses_all_remaining_ui_ops() {
        let params = vec![
            Value::from(vec![
                Value::from("msg_set_pos"),
                Value::from(vec![
                    Value::from(5u64),
                    Value::from(23u64),
                    Value::from(false),
                    Value::from(" "),
                    Value::from(200i64),
                    Value::from(2u64),
                ]),
            ]),
            Value::from(vec![
                Value::from("grid_scroll"),
                Value::from(vec![
                    Value::from(2u64),
                    Value::from(0u64),
                    Value::from(10u64),
                    Value::from(0u64),
                    Value::from(40u64),
                    Value::from(-3i64),
                    Value::from(0i64),
                ]),
            ]),
            Value::from(vec![
                Value::from("grid_clear"),
                Value::from(vec![Value::from(2u64)]),
            ]),
            Value::from(vec![
                Value::from("win_hide"),
                Value::from(vec![Value::from(2u64)]),
            ]),
            Value::from(vec![
                Value::from("win_close"),
                Value::from(vec![Value::from(2u64)]),
            ]),
            Value::from(vec![
                Value::from("grid_destroy"),
                Value::from(vec![Value::from(2u64)]),
            ]),
            Value::from(vec![
                Value::from("grid_cursor_goto"),
                Value::from(vec![
                    Value::from(3u64),
                    Value::from(1u64),
                    Value::from(4u64),
                ]),
            ]),
            Value::from(vec![
                Value::from("default_colors_set"),
                Value::from(vec![
                    Value::from(0x112233u64),
                    Value::from(0x445566u64),
                    Value::from(-1i64),
                    Value::from(0u64),
                    Value::from(0u64),
                ]),
            ]),
            Value::from(vec![
                Value::from("hl_attr_define"),
                Value::from(vec![
                    Value::from(42u64),
                    Value::Map(vec![
                        (Value::from("foreground"), Value::from(0xffffffu64)),
                        (Value::from("bold"), Value::from(true)),
                        (Value::from("undercurl"), Value::from(true)),
                        (Value::from("unknown"), Value::from(123u64)),
                    ]),
                    Value::Map(vec![]),
                    Value::Array(vec![]),
                ]),
            ]),
            Value::from(vec![
                Value::from("mode_info_set"),
                Value::from(vec![
                    Value::from(true),
                    Value::from(vec![Value::Map(vec![
                        (Value::from("cursor_shape"), Value::from("vertical")),
                        (Value::from("cell_percentage"), Value::from(25u64)),
                        (Value::from("attr_id"), Value::from(3u64)),
                    ])]),
                ]),
            ]),
            Value::from(vec![
                Value::from("mode_change"),
                Value::from(vec![Value::from("insert"), Value::from(2u64)]),
            ]),
            Value::from(vec![Value::from("busy_start"), Value::Array(vec![])]),
            Value::from(vec![Value::from("busy_stop"), Value::Array(vec![])]),
            Value::from(vec![
                Value::from("set_title"),
                Value::from(vec![Value::from("nvgui")]),
            ]),
            Value::from(vec![Value::from("flush"), Value::Array(vec![])]),
        ];

        assert_eq!(
            parse_redraw(&params),
            vec![
                UiOp::MsgSetPos {
                    grid: GridId(5),
                    row: 23,
                    z: 200,
                    order: 2,
                },
                UiOp::GridScroll {
                    grid: GridId(2),
                    top: 0,
                    bottom: 10,
                    left: 0,
                    right: 40,
                    rows: -3,
                },
                UiOp::GridClear(GridId(2)),
                UiOp::WinHide(GridId(2)),
                UiOp::WinClose(GridId(2)),
                UiOp::GridDestroy(GridId(2)),
                UiOp::CursorGoto {
                    grid: GridId(3),
                    row: 1,
                    col: 4,
                },
                UiOp::DefaultColors {
                    fg: 0x112233,
                    bg: 0x445566,
                    sp: 0,
                },
                UiOp::HlAttr {
                    id: 42,
                    attr: HlAttr {
                        fg: Some(0xffffff),
                        bold: true,
                        undercurl: true,
                        ..HlAttr::default()
                    },
                },
                UiOp::ModeInfo(vec![ModeInfo {
                    shape: CursorShape::Vertical,
                    percentage: 25,
                    attr_id: 3,
                }]),
                UiOp::ModeChange {
                    name: "insert".into(),
                    index: 2,
                },
                UiOp::BusyStart,
                UiOp::BusyStop,
                UiOp::SetTitle("nvgui".into()),
                UiOp::Flush,
            ]
        );
    }

    #[test]
    fn skips_malformed_and_unknown_events_without_panic() {
        let params = vec![
            Value::from(99u64),
            Value::from(vec![Value::from(123u64)]),
            Value::from(vec![Value::from("nonexistent_event"), Value::Array(vec![])]),
            Value::from(vec![
                Value::from("win_pos"),
                Value::from(vec![
                    Value::from(2u64),
                    Value::Ext(0, vec![0x01]), // Buffer ext, not Window
                    Value::from(0u64),
                    Value::from(0u64),
                    Value::from(10u64),
                    Value::from(10u64),
                ]),
                Value::from(vec![
                    Value::from(2u64),
                    Value::Ext(1, vec![0xcd, 0x03]), // truncated msgpack int
                    Value::from(0u64),
                    Value::from(0u64),
                    Value::from(10u64),
                    Value::from(10u64),
                ]),
                Value::from(vec![
                    Value::from(2u64),
                    Value::Ext(1, vec![0x01, 0x02]), // trailing garbage
                    Value::from(0u64),
                    Value::from(0u64),
                    Value::from(10u64),
                    Value::from(10u64),
                ]),
            ]),
            Value::from(vec![
                Value::from("grid_line"),
                Value::from(vec![
                    Value::from(1u64),
                    Value::from(0u64),
                    Value::from(0u64),
                    Value::from(vec![Value::from("not_a_cell")]),
                ]),
            ]),
            Value::from(vec![Value::from("flush"), Value::Array(vec![])]),
        ];

        assert_eq!(parse_redraw(&params), vec![UiOp::Flush]);
    }
}
