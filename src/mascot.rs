//! Driver Buddy's mascot: a 16x16 pixel critter in warm orange with a little spark on its head.

use eframe::egui::{Color32, Painter, Pos2, Rect, Vec2};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mood {
    Idle,
    Blink,
    Working,
    Happy,
    Sad,
}

const BODY: Color32 = Color32::from_rgb(0xD9, 0x77, 0x57);
const SHADE: Color32 = Color32::from_rgb(0xB8, 0x5A, 0x3B);
const SPARK: Color32 = Color32::from_rgb(0xF2, 0xB3, 0x6B);
const EYE: Color32 = Color32::from_rgb(0x2B, 0x20, 0x18);
const SHINE: Color32 = Color32::WHITE;
const CHEEK: Color32 = Color32::from_rgb(0xF2, 0x9A, 0x8A);

/// Pixels as (x, y, color); later pixels draw over earlier ones.
pub fn pixels(mood: Mood) -> Vec<(u8, u8, Color32)> {
    let mut px = Vec::with_capacity(160);
    let mut put = |x: u8, y: u8, c: Color32| px.push((x, y, c));

    for (x, y) in [(8, 0), (7, 1), (8, 1), (9, 1), (8, 2)] {
        put(x, y, SPARK);
    }
    // Rounded body, rows 3-13; the bottom two rows are shaded.
    for y in 3u8..=13 {
        let (from, to) = match y {
            3 | 13 => (4, 11),
            4 | 12 => (3, 12),
            _ => (2, 13),
        };
        for x in from..=to {
            put(x, y, if y >= 12 { SHADE } else { BODY });
        }
    }
    // Arms, feet, cheeks.
    put(1, 8, BODY);
    put(1, 9, SHADE);
    put(14, 8, BODY);
    put(14, 9, SHADE);
    for x in [4, 5, 10, 11] {
        put(x, 14, SHADE);
    }
    put(3, 10, CHEEK);
    put(12, 10, CHEEK);

    match mood {
        Mood::Happy => {
            for (x, y) in [(4, 8), (5, 7), (6, 8), (9, 8), (10, 7), (11, 8)] {
                put(x, y, EYE);
            }
            for (x, y) in [(6, 10), (7, 11), (8, 11), (9, 10)] {
                put(x, y, EYE);
            }
        }
        Mood::Sad => {
            for (x, y) in [(4, 6), (5, 6), (10, 6), (11, 6)] {
                put(x, y, SHADE);
            }
            put(5, 8, EYE);
            put(10, 8, EYE);
            for (x, y) in [(6, 11), (7, 10), (8, 10), (9, 11)] {
                put(x, y, EYE);
            }
        }
        Mood::Blink => {
            for x in [4, 5, 10, 11] {
                put(x, 8, EYE);
            }
            put(7, 10, EYE);
            put(8, 10, EYE);
        }
        Mood::Working => {
            for (x, y) in [(5, 8), (5, 9), (10, 8), (10, 9)] {
                put(x, y, EYE);
            }
            put(5, 8, SHINE);
            put(10, 8, SHINE);
            put(7, 11, EYE);
            put(8, 11, EYE);
        }
        Mood::Idle => {
            for (x, y) in [(5, 7), (5, 8), (10, 7), (10, 8)] {
                put(x, y, EYE);
            }
            put(5, 7, SHINE);
            put(10, 7, SHINE);
            for (x, y) in [(6, 10), (7, 11), (8, 11), (9, 10)] {
                put(x, y, EYE);
            }
        }
    }
    px
}

/// Paints the mascot with its top-left corner at `origin`, `cell` points per pixel.
pub fn paint(painter: &Painter, origin: Pos2, cell: f32, mood: Mood) {
    for (x, y, c) in pixels(mood) {
        let min = origin + Vec2::new(x as f32 * cell, y as f32 * cell);
        // A hair of overlap hides seams between pixels at fractional scales.
        painter.rect_filled(Rect::from_min_size(min, Vec2::splat(cell + 0.4)), 0.0, c);
    }
}

/// The idle mascot as RGBA pixels, `size` x `size`, for the window icon.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    let cell = size / 16;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for (x, y, c) in pixels(Mood::Idle) {
        for dy in 0..cell {
            for dx in 0..cell {
                let px = x as u32 * cell + dx;
                let py = y as u32 * cell + dy;
                let i = ((py * size + px) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&[c.r(), c.g(), c.b(), 255]);
            }
        }
    }
    rgba
}
