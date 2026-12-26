//! Box-drawing ve blok elemanları (U+2500–U+259F) için boşluksuz piksel-kesin çizim.

use crate::quad::RectInstance;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    None,
    Light,
    Heavy,
    Double,
}

/// Karakteri prosedürel dikdörtgenlerle hücreye çizmeye çalışır.
/// Destekleniyorsa `true` döner; `false` dönerse şekillendirmeye (font) düşülür.
pub(crate) fn emit_box_or_block(
    ch: char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: [f32; 4],
    out: &mut Vec<RectInstance>,
) -> bool {
    let code = ch as u32;
    if !(0x2500..=0x259F).contains(&code) {
        return false;
    }

    // Blok elemanları: U+2580..=U+259F
    if (0x2580..=0x259F).contains(&code) {
        return emit_block(ch, x, y, w, h, color, out);
    }

    // Standart box-drawing (hafif, kalın, çift, yuvarlak köşe ve karışık birleşimler).
    if let Some((up, down, left, right)) = box_arms(ch) {
        draw_arms(x, y, w, h, color, up, down, left, right, out);
        return true;
    }

    false
}

fn push_rect(out: &mut Vec<RectInstance>, x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) {
    if w > 0.0 && h > 0.0 {
        out.push(RectInstance::solid(x, y, w, h, color));
    }
}

fn emit_block(
    ch: char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: [f32; 4],
    out: &mut Vec<RectInstance>,
) -> bool {
    let r = |rx: f32, ry: f32, rw: f32, rh: f32, out: &mut Vec<RectInstance>| {
        push_rect(out, x + rx, y + ry, rw, rh, color);
    };
    let shade = |alpha_mul: f32, out: &mut Vec<RectInstance>| {
        let c = [color[0], color[1], color[2], color[3] * alpha_mul];
        push_rect(out, x, y, w, h, c);
    };

    let hw = (w * 0.5).floor();
    let hh = (h * 0.5).floor();
    let rw = w - hw;
    let bh = h - hh;
    let e_h = |n: f32| (h * n / 8.0).round();
    let e_w = |n: f32| (w * n / 8.0).round();

    match ch {
        '\u{2580}' => r(0.0, 0.0, w, hh, out), // ▀
        '\u{2581}' => {
            let bh = e_h(1.0).max(1.0);
            r(0.0, h - bh, w, bh, out);
        }
        '\u{2582}' => {
            let bh = e_h(2.0).max(1.0);
            r(0.0, h - bh, w, bh, out);
        }
        '\u{2583}' => {
            let bh = e_h(3.0).max(1.0);
            r(0.0, h - bh, w, bh, out);
        }
        '\u{2584}' => r(0.0, hh, w, bh, out), // ▄
        '\u{2585}' => {
            let bh = e_h(5.0);
            r(0.0, h - bh, w, bh, out);
        }
        '\u{2586}' => {
            let bh = e_h(6.0);
            r(0.0, h - bh, w, bh, out);
        }
        '\u{2587}' => {
            let bh = e_h(7.0);
            r(0.0, h - bh, w, bh, out);
        }
        '\u{2588}' => r(0.0, 0.0, w, h, out),        // █
        '\u{2589}' => r(0.0, 0.0, e_w(7.0), h, out), // ▉
        '\u{258A}' => r(0.0, 0.0, e_w(6.0), h, out), // ▊
        '\u{258B}' => r(0.0, 0.0, e_w(5.0), h, out), // ▋
        '\u{258C}' => r(0.0, 0.0, hw, h, out),       // ▌
        '\u{258D}' => {
            let lw = e_w(3.0).max(1.0);
            r(0.0, 0.0, lw, h, out);
        }
        '\u{258E}' => {
            let lw = e_w(2.0).max(1.0);
            r(0.0, 0.0, lw, h, out);
        }
        '\u{258F}' => {
            let lw = e_w(1.0).max(1.0);
            r(0.0, 0.0, lw, h, out);
        }
        '\u{2590}' => r(hw, 0.0, rw, h, out), // ▐
        '\u{2591}' => shade(0.25, out),       // ░
        '\u{2592}' => shade(0.50, out),       // ▒
        '\u{2593}' => shade(0.75, out),       // ▓
        '\u{2594}' => {
            let th = e_h(1.0).max(1.0);
            r(0.0, 0.0, w, th, out);
        }
        '\u{2595}' => {
            let tw = e_w(1.0).max(1.0);
            r(w - tw, 0.0, tw, h, out);
        }
        '\u{2596}' => r(0.0, hh, hw, bh, out),  // ▖
        '\u{2597}' => r(hw, hh, rw, bh, out),   // ▗
        '\u{2598}' => r(0.0, 0.0, hw, hh, out), // ▘
        '\u{2599}' => {
            r(0.0, 0.0, hw, h, out);
            r(hw, hh, rw, bh, out);
        }
        '\u{259A}' => {
            r(0.0, 0.0, hw, hh, out);
            r(hw, hh, rw, bh, out);
        }
        '\u{259B}' => {
            r(0.0, 0.0, w, hh, out);
            r(0.0, hh, hw, bh, out);
        }
        '\u{259C}' => {
            r(0.0, 0.0, w, hh, out);
            r(hw, hh, rw, bh, out);
        }
        '\u{259D}' => r(hw, 0.0, rw, hh, out), // ▝
        '\u{259E}' => {
            r(hw, 0.0, rw, hh, out);
            r(0.0, hh, hw, bh, out);
        }
        '\u{259F}' => {
            r(hw, 0.0, rw, hh, out);
            r(0.0, hh, w, bh, out);
        }
        _ => return false,
    }
    true
}

/// `(up, down, left, right)` çizgi türleri.
fn box_arms(ch: char) -> Option<(Line, Line, Line, Line)> {
    use Line::{Double as D, Heavy as H, Light as L, None as N};
    Some(match ch {
        // Temel hafif
        '\u{2500}' => (N, N, L, L), // ─
        '\u{2501}' => (N, N, H, H), // ━
        '\u{2502}' => (L, L, N, N), // │
        '\u{2503}' => (H, H, N, N), // ┃
        // Köşeler
        '\u{250C}' => (N, L, N, L), // ┌
        '\u{250D}' => (N, L, N, H),
        '\u{250E}' => (N, H, N, L),
        '\u{250F}' => (N, H, N, H), // ┏
        '\u{2510}' => (N, L, L, N), // ┐
        '\u{2511}' => (N, L, H, N),
        '\u{2512}' => (N, H, L, N),
        '\u{2513}' => (N, H, H, N), // ┓
        '\u{2514}' => (L, N, N, L), // └
        '\u{2515}' => (L, N, N, H),
        '\u{2516}' => (H, N, N, L),
        '\u{2517}' => (H, N, N, H), // ┗
        '\u{2518}' => (L, N, L, N), // ┘
        '\u{2519}' => (L, N, H, N),
        '\u{251A}' => (H, N, L, N),
        '\u{251B}' => (H, N, H, N), // ┛
        // T-birleşimler
        '\u{251C}' => (L, L, N, L), // ├
        '\u{251D}' => (L, L, N, H),
        '\u{251E}' => (H, L, N, L),
        '\u{251F}' => (L, H, N, L),
        '\u{2520}' => (H, H, N, L),
        '\u{2521}' => (H, L, N, H),
        '\u{2522}' => (L, H, N, H),
        '\u{2523}' => (H, H, N, H), // ┣
        '\u{2524}' => (L, L, L, N), // ┤
        '\u{2525}' => (L, L, H, N),
        '\u{2526}' => (H, L, L, N),
        '\u{2527}' => (L, H, L, N),
        '\u{2528}' => (H, H, L, N),
        '\u{2529}' => (H, L, H, N),
        '\u{252A}' => (L, H, H, N),
        '\u{252B}' => (H, H, H, N), // ┫
        '\u{252C}' => (N, L, L, L), // ┬
        '\u{252D}' => (N, L, H, L),
        '\u{252E}' => (N, L, L, H),
        '\u{252F}' => (N, L, H, H),
        '\u{2530}' => (N, H, L, L),
        '\u{2531}' => (N, H, H, L),
        '\u{2532}' => (N, H, L, H),
        '\u{2533}' => (N, H, H, H), // ┳
        '\u{2534}' => (L, N, L, L), // ┴
        '\u{2535}' => (L, N, H, L),
        '\u{2536}' => (L, N, L, H),
        '\u{2537}' => (L, N, H, H),
        '\u{2538}' => (H, N, L, L),
        '\u{2539}' => (H, N, H, L),
        '\u{253A}' => (H, N, L, H),
        '\u{253B}' => (H, N, H, H), // ┻
        // Artı
        '\u{253C}' => (L, L, L, L), // ┼
        '\u{253D}' => (L, L, H, L),
        '\u{253E}' => (L, L, L, H),
        '\u{253F}' => (L, L, H, H),
        '\u{2540}' => (H, L, L, L),
        '\u{2541}' => (L, H, L, L),
        '\u{2542}' => (H, H, L, L),
        '\u{2543}' => (H, L, H, L),
        '\u{2544}' => (H, L, L, H),
        '\u{2545}' => (L, H, H, L),
        '\u{2546}' => (L, H, L, H),
        '\u{2547}' => (H, L, H, H),
        '\u{2548}' => (L, H, H, H),
        '\u{2549}' => (H, H, H, L),
        '\u{254A}' => (H, H, L, H),
        '\u{254B}' => (H, H, H, H), // ╋
        // Çift çizgiler
        '\u{2550}' => (N, N, D, D), // ═
        '\u{2551}' => (D, D, N, N), // ║
        '\u{2552}' => (N, L, N, D),
        '\u{2553}' => (N, D, N, L),
        '\u{2554}' => (N, D, N, D), // ╔
        '\u{2555}' => (N, L, D, N),
        '\u{2556}' => (N, D, L, N),
        '\u{2557}' => (N, D, D, N), // ╗
        '\u{2558}' => (L, N, N, D),
        '\u{2559}' => (D, N, N, L),
        '\u{255A}' => (D, N, N, D), // ╚
        '\u{255B}' => (L, N, D, N),
        '\u{255C}' => (D, N, L, N),
        '\u{255D}' => (D, N, D, N), // ╝
        '\u{255E}' => (L, L, N, D),
        '\u{255F}' => (D, D, N, L),
        '\u{2560}' => (D, D, N, D), // ╠
        '\u{2561}' => (L, L, D, N),
        '\u{2562}' => (D, D, L, N),
        '\u{2563}' => (D, D, D, N), // ╣
        '\u{2564}' => (N, L, D, D),
        '\u{2565}' => (N, D, L, L),
        '\u{2566}' => (N, D, D, D), // ╦
        '\u{2567}' => (L, N, D, D),
        '\u{2568}' => (D, N, L, L),
        '\u{2569}' => (D, N, D, D), // ╩
        '\u{256A}' => (L, L, D, D),
        '\u{256B}' => (D, D, L, L),
        '\u{256C}' => (D, D, D, D), // ╬
        // Yuvarlak köşeler (keskin birleşim, boşluksuz)
        '\u{256D}' => (N, L, N, L), // ╭
        '\u{256E}' => (N, L, L, N), // ╮
        '\u{256F}' => (L, N, L, N), // ╯
        '\u{2570}' => (L, N, N, L), // ╰
        // Yarım çizgiler
        '\u{2574}' => (N, N, L, N),
        '\u{2575}' => (L, N, N, N),
        '\u{2576}' => (N, N, N, L),
        '\u{2577}' => (N, L, N, N),
        '\u{2578}' => (N, N, H, N),
        '\u{2579}' => (H, N, N, N),
        '\u{257A}' => (N, N, N, H),
        '\u{257B}' => (N, H, N, N),
        '\u{257C}' => (N, N, L, H),
        '\u{257D}' => (L, H, N, N),
        '\u{257E}' => (N, N, H, L),
        '\u{257F}' => (H, L, N, N),
        _ => return None,
    })
}

#[allow(clippy::too_many_arguments)]
fn draw_arms(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: [f32; 4],
    up: Line,
    down: Line,
    left: Line,
    right: Line,
    out: &mut Vec<RectInstance>,
) {
    let light = (h / 16.0).round().max(1.0);
    let heavy = (light * 2.0).min(w.min(h) * 0.5).max(light + 1.0);
    let gap = light;

    let cx = ((w - light) * 0.5).floor();
    let cy = ((h - light) * 0.5).floor();
    let v_mid = (w * 0.5).floor();
    let h_mid = (h * 0.5).floor();

    let v_thickness = |l: Line| match l {
        Line::Heavy => heavy,
        _ => light,
    };
    let h_thickness = |l: Line| match l {
        Line::Heavy => heavy,
        _ => light,
    };

    // Yatay çizgilerin dikey merkezden yukarı/aşağı sınırı (köşe boşluğu kalmaması için).
    let max_h = match (left, right) {
        (Line::Double, _) | (_, Line::Double) => light * 2.0 + gap,
        (Line::Heavy, _) | (_, Line::Heavy) => heavy,
        (Line::Light, _) | (_, Line::Light) => light,
        _ => 0.0,
    };
    let max_v = match (up, down) {
        (Line::Double, _) | (_, Line::Double) => light * 2.0 + gap,
        (Line::Heavy, _) | (_, Line::Heavy) => heavy,
        (Line::Light, _) | (_, Line::Light) => light,
        _ => 0.0,
    };

    let h_join_start = (v_mid - (max_v * 0.5).floor()).max(0.0);
    let h_join_end = (h_join_start + max_v).min(w);
    let v_join_start = (h_mid - (max_h * 0.5).floor()).max(0.0);
    let v_join_end = (v_join_start + max_h).min(h);

    // Yukarı
    match up {
        Line::None => {}
        Line::Light | Line::Heavy => {
            let t = v_thickness(up);
            let lx = if t == light {
                cx
            } else {
                (v_mid - (t * 0.5).floor()).max(0.0)
            };
            push_rect(out, x + lx, y, t, v_join_end, color);
        }
        Line::Double => {
            let x1 = (v_mid - (max_v * 0.5).floor()).max(0.0);
            let x2 = (x1 + light + gap).min(w - light);
            let end_l = if left == Line::Double {
                v_join_start + light
            } else {
                v_join_end
            };
            let end_r = if right == Line::Double {
                v_join_start + light
            } else {
                v_join_end
            };
            push_rect(out, x + x1, y, light, end_l, color);
            push_rect(out, x + x2, y, light, end_r, color);
        }
    }

    // Aşağı
    match down {
        Line::None => {}
        Line::Light | Line::Heavy => {
            let t = v_thickness(down);
            let lx = if t == light {
                cx
            } else {
                (v_mid - (t * 0.5).floor()).max(0.0)
            };
            push_rect(out, x + lx, y + v_join_start, t, h - v_join_start, color);
        }
        Line::Double => {
            let x1 = (v_mid - (max_v * 0.5).floor()).max(0.0);
            let x2 = (x1 + light + gap).min(w - light);
            let start_l = if left == Line::Double {
                (v_join_end - light).max(0.0)
            } else {
                v_join_start
            };
            let start_r = if right == Line::Double {
                (v_join_end - light).max(0.0)
            } else {
                v_join_start
            };
            push_rect(out, x + x1, y + start_l, light, h - start_l, color);
            push_rect(out, x + x2, y + start_r, light, h - start_r, color);
        }
    }

    // Sol
    match left {
        Line::None => {}
        Line::Light | Line::Heavy => {
            let t = h_thickness(left);
            let ly = if t == light {
                cy
            } else {
                (h_mid - (t * 0.5).floor()).max(0.0)
            };
            push_rect(out, x, y + ly, h_join_end, t, color);
        }
        Line::Double => {
            let y1 = (h_mid - (max_h * 0.5).floor()).max(0.0);
            let y2 = (y1 + light + gap).min(h - light);
            let end_t = if up == Line::Double {
                h_join_start + light
            } else {
                h_join_end
            };
            let end_b = if down == Line::Double {
                h_join_start + light
            } else {
                h_join_end
            };
            push_rect(out, x, y + y1, end_t, light, color);
            push_rect(out, x, y + y2, end_b, light, color);
        }
    }

    // Sağ
    match right {
        Line::None => {}
        Line::Light | Line::Heavy => {
            let t = h_thickness(right);
            let ly = if t == light {
                cy
            } else {
                (h_mid - (t * 0.5).floor()).max(0.0)
            };
            push_rect(out, x + h_join_start, y + ly, w - h_join_start, t, color);
        }
        Line::Double => {
            let y1 = (h_mid - (max_h * 0.5).floor()).max(0.0);
            let y2 = (y1 + light + gap).min(h - light);
            let start_t = if up == Line::Double {
                (h_join_end - light).max(0.0)
            } else {
                h_join_start
            };
            let start_b = if down == Line::Double {
                (h_join_end - light).max(0.0)
            } else {
                h_join_start
            };
            push_rect(out, x + start_t, y + y1, w - start_t, light, color);
            push_rect(out, x + start_b, y + y2, w - start_b, light, color);
        }
    }
}
