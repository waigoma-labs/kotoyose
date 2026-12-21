//! タスクバーのアイコンに重ねる、件数の絵。赤い角丸の四角に、3x5 の点字体で数字を描く。
//!
//! 重ね絵の寸法は小さいアイコンの寸法 (表示倍率 100% で 16、200% で 32) に合わせる。
//! 文字が 1〜2 字なら 2 倍、`99+` の 3 字は 1 倍で描く (16 px に収めるため)。

const BACKGROUND: [u8; 4] = [0xd9, 0x3c, 0x3c, 0xff];
const FOREGROUND: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
const GLYPH_WIDTH: u32 = 3;
const GLYPH_HEIGHT: u32 = 5;

const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];
const PLUS: [u8; 5] = [0b000, 0b010, 0b111, 0b010, 0b000];

fn glyph(ch: char) -> Option<[u8; 5]> {
    match ch {
        '0'..='9' => Some(DIGITS[ch as usize - '0' as usize]),
        '+' => Some(PLUS),
        _ => None,
    }
}

/// 一辺 `size` px の RGBA の絵を描く。`label` は数字と `+` だけ (それ以外の文字は飛ばす)。
pub fn render(size: u32, label: &str) -> Vec<u8> {
    let size = size.max(16);
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let radius = size as f32 / 4.0;
    for y in 0..size {
        for x in 0..size {
            if inside_rounded_square(x, y, size, radius) {
                put(&mut pixels, size, x, y, BACKGROUND);
            }
        }
    }
    let glyphs: Vec<[u8; 5]> = label.chars().filter_map(glyph).collect();
    if glyphs.is_empty() {
        return pixels;
    }
    let unit = (size / 16).max(1);
    let scale = if glyphs.len() <= 2 { 2 * unit } else { unit };
    let gap = scale;
    let count = glyphs.len() as u32;
    let width = count * GLYPH_WIDTH * scale + (count - 1) * gap;
    let height = GLYPH_HEIGHT * scale;
    let left = size.saturating_sub(width) / 2;
    let top = size.saturating_sub(height) / 2;
    for (index, rows) in glyphs.iter().enumerate() {
        let origin = left + index as u32 * (GLYPH_WIDTH * scale + gap);
        for (row, bits) in rows.iter().enumerate() {
            for column in 0..GLYPH_WIDTH {
                if bits >> (GLYPH_WIDTH - 1 - column) & 1 == 1 {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let x = origin + column * scale + dx;
                            let y = top + row as u32 * scale + dy;
                            if x < size && y < size {
                                put(&mut pixels, size, x, y, FOREGROUND);
                            }
                        }
                    }
                }
            }
        }
    }
    pixels
}

fn put(pixels: &mut [u8], size: u32, x: u32, y: u32, color: [u8; 4]) {
    let offset = ((y * size + x) * 4) as usize;
    pixels[offset..offset + 4].copy_from_slice(&color);
}

/// 画素の中心が角丸の四角の内側か。
fn inside_rounded_square(x: u32, y: u32, size: u32, radius: f32) -> bool {
    let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
    let edge = size as f32;
    let dx = (radius - cx).max(cx - (edge - radius)).max(0.0);
    let dy = (radius - cy).max(cy - (edge - radius)).max(0.0);
    dx * dx + dy * dy <= radius * radius
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(pixels: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * size + x) * 4) as usize;
        pixels[offset..offset + 4].try_into().unwrap()
    }

    fn count_color(pixels: &[u8], color: [u8; 4]) -> usize {
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|chunk| **chunk == color)
            .count()
    }

    #[test]
    fn corners_are_transparent_and_the_body_is_red() {
        let pixels = render(16, "3");
        assert_eq!(pixels.len(), 16 * 16 * 4);
        assert_eq!(pixel(&pixels, 16, 0, 0)[3], 0);
        assert_eq!(pixel(&pixels, 16, 15, 15)[3], 0);
        assert_eq!(pixel(&pixels, 16, 1, 8), BACKGROUND);
    }

    #[test]
    fn a_digit_is_drawn_in_white_at_twice_the_font_size() {
        let pixels = render(16, "8");
        // 8 は 3x5 の字形のうち 13 マス。2 倍で 1 マス 4 画素。
        assert_eq!(count_color(&pixels, FOREGROUND), 13 * 4);
        let one = render(16, "1");
        assert_eq!(count_color(&one, FOREGROUND), 8 * 4);
    }

    #[test]
    fn digits_are_distinct_and_deterministic() {
        let images: Vec<Vec<u8>> = (0..10).map(|n| render(16, &n.to_string())).collect();
        for (a, left) in images.iter().enumerate() {
            for (b, right) in images.iter().enumerate() {
                assert_eq!(a == b, left == right, "{a} vs {b}");
            }
        }
        assert_eq!(render(16, "42"), render(16, "42"));
    }

    #[test]
    fn two_digits_and_the_overflow_label_fit_inside_the_icon() {
        for label in ["42", "99", "99+"] {
            let pixels = render(16, label);
            assert!(count_color(&pixels, FOREGROUND) > 0, "{label}");
            // 文字は四辺に触れない (縁の 1 画素は背景か透明)。
            for i in 0..16 {
                for (x, y) in [(0, i), (15, i), (i, 0), (i, 15)] {
                    assert_ne!(pixel(&pixels, 16, x, y), FOREGROUND, "{label} {x},{y}");
                }
            }
        }
    }

    #[test]
    fn larger_sizes_scale_the_glyphs() {
        let small = count_color(&render(16, "5"), FOREGROUND);
        let large = count_color(&render(32, "5"), FOREGROUND);
        assert_eq!(large, small * 4);
    }

    #[test]
    fn empty_or_unsupported_labels_draw_only_the_background() {
        assert_eq!(count_color(&render(16, ""), FOREGROUND), 0);
        assert_eq!(count_color(&render(16, "x?"), FOREGROUND), 0);
        // 小さすぎる寸法は 16 に直す。
        assert_eq!(render(4, "1").len(), 16 * 16 * 4);
    }
}
