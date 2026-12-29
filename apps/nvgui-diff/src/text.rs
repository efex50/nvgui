//! Yazı tipi yüklemeden tek bir uyarı yazmak için 5x8 bit eşlem harfler.
const GLYPHS: [(char, [u8; 8]); 11] = [
    ('b', [0x10, 0x10, 0x16, 0x19, 0x11, 0x11, 0x1e, 0]),
    ('u', [0, 0, 0x11, 0x11, 0x11, 0x13, 0x0d, 0]),
    ('s', [0, 0, 0x0e, 0x10, 0x0e, 0x01, 0x1e, 0]),
    ('ü', [0x0a, 0, 0x11, 0x11, 0x11, 0x13, 0x0d, 0]),
    ('r', [0, 0, 0x16, 0x19, 0x10, 0x10, 0x10, 0]),
    ('m', [0, 0, 0x1a, 0x15, 0x15, 0x11, 0x11, 0]),
    ('d', [0x01, 0x01, 0x0d, 0x13, 0x11, 0x11, 0x0f, 0]),
    ('e', [0, 0, 0x0e, 0x11, 0x1f, 0x10, 0x0e, 0]),
    ('y', [0, 0, 0x11, 0x11, 0x0f, 0x01, 0x0e, 0]),
    ('o', [0, 0, 0x0e, 0x11, 0x11, 0x11, 0x0e, 0]),
    ('k', [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12, 0]),
];

/// `area` = (sol, genişlik, yükseklik). Sığmazsa bir şey çizmez.
pub fn centered(text: &str, area: (u32, u32, u32), stride: u32, pixels: &mut [u8]) {
    let (left, width, height) = area;
    let cells = text.chars().count() as u32 * 6;
    let zoom = (width / (cells + 4)).min(height / 16).min(3);
    if zoom == 0 {
        return;
    }
    let (x0, y0) = (left + (width - cells * zoom) / 2, (height - 8 * zoom) / 2);
    let mut fill = |x: u32, y: u32, color: [u8; 4]| {
        let i = (y * stride + x * 4) as usize;
        if let Some(p) = pixels.get_mut(i..i + 4) {
            p.copy_from_slice(&color);
        }
    };
    let pad = 2 * zoom;
    for y in y0.saturating_sub(pad)..y0 + 8 * zoom + pad {
        for x in x0.saturating_sub(pad)..x0 + cells * zoom + pad {
            fill(x, y, [0, 0, 0, 255]);
        }
    }
    for (n, ch) in text.chars().enumerate() {
        let Some((_, rows)) = GLYPHS.iter().find(|g| g.0 == ch) else {
            continue;
        };
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if bits & (0x10 >> col) != 0 {
                    for dy in 0..zoom {
                        for dx in 0..zoom {
                            fill(
                                x0 + (n as u32 * 6 + col) * zoom + dx,
                                y0 + row as u32 * zoom + dy,
                                [255; 4],
                            );
                        }
                    }
                }
            }
        }
    }
}
