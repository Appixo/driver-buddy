//! The app icon: a tall faceted gem. Each app in the family has its own colour (Workout Buddy green,
//! Driver Buddy red, Trade Buddy blue). The same drawing as in Workout Buddy's `src/gem.rs`, so the
//! three stay alike; the exe icon is the matching .ico in `assets/`.

#[allow(dead_code)] // the family colours
pub const GREEN: [u8; 3] = [0x2F, 0xB8, 0x3A];
#[allow(dead_code)] // the family colours
pub const RED: [u8; 3] = [0xD8, 0x2A, 0x2A];
#[allow(dead_code)] // the family colours
pub const BLUE: [u8; 3] = [0x2C, 0x6C, 0xE0];

type P = (f32, f32);

/// The six corners of a tall hexagon around (cx, cy), from the top, clockwise.
fn hexagon(cx: f32, cy: f32, hw: f32, hh: f32, shoulder: f32) -> [P; 6] {
    [
        (cx, cy - hh),
        (cx + hw, cy - hh + shoulder),
        (cx + hw, cy + hh - shoulder),
        (cx, cy + hh),
        (cx - hw, cy + hh - shoulder),
        (cx - hw, cy - hh + shoulder),
    ]
}

/// Inside a convex polygon whose corners go clockwise (on screen, y down).
fn inside(poly: &[P], p: P) -> bool {
    (0..poly.len()).all(|i| {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0) >= 0.0
    })
}

fn shade(c: [u8; 3], f: f32) -> [f32; 3] {
    let mix = |v: u8| {
        let v = v as f32;
        if f >= 1.0 {
            v + (255.0 - v) * (f - 1.0)
        } else {
            v * f
        }
    };
    [mix(c[0]), mix(c[1]), mix(c[2])]
}

/// RGBA pixels, `size` x `size`, of the gem in `base` colour.
pub fn rgba(size: u32, base: [u8; 3]) -> Vec<u8> {
    let s = size as f32;
    let (cx, cy) = (s / 2.0, s / 2.0);
    let (hh, hw) = (s * 0.47, s * 0.27);
    let outline = (s * 0.035).max(1.0);
    let edge = hexagon(cx, cy, hw, hh, hw * 0.95);
    let outer = hexagon(
        cx,
        cy,
        hw - outline,
        hh - outline * 1.3,
        (hw - outline) * 0.95,
    );
    let inner = hexagon(cx, cy, hw * 0.48, hh * 0.62, hw * 0.48 * 0.95);
    // Light from the top left: bright facets there, dark ones bottom right.
    let facets = [1.45, 1.05, 0.62, 0.45, 0.7, 1.2];
    let dark = shade(base, 0.32);
    let mut out = vec![0u8; (size * size * 4) as usize];
    const N: usize = 4;
    for y in 0..size {
        for x in 0..size {
            let (mut acc, mut hits) = ([0.0f32; 3], 0usize);
            for sy in 0..N {
                for sx in 0..N {
                    let p = (
                        x as f32 + (sx as f32 + 0.5) / N as f32,
                        y as f32 + (sy as f32 + 0.5) / N as f32,
                    );
                    if !inside(&edge, p) {
                        continue;
                    }
                    let c = if !inside(&outer, p) {
                        dark
                    } else if inside(&inner, p) {
                        // The table: a soft top-to-bottom gradient and a light streak on the left.
                        let t = (p.1 - (cy - hh * 0.62)) / (hh * 1.24);
                        let streak =
                            p.0 < cx - hw * 0.2 && p.0 > cx - hw * 0.36 && t > 0.12 && t < 0.55;
                        shade(base, if streak { 1.55 } else { 1.12 - 0.3 * t })
                    } else {
                        let f = (0..6)
                            .find(|&i| {
                                inside(
                                    &[outer[i], outer[(i + 1) % 6], inner[(i + 1) % 6], inner[i]],
                                    p,
                                )
                            })
                            .map(|i| facets[i])
                            .unwrap_or(1.0);
                        shade(base, f)
                    };
                    for k in 0..3 {
                        acc[k] += c[k];
                    }
                    hits += 1;
                }
            }
            if hits > 0 {
                let i = ((y * size + x) * 4) as usize;
                for k in 0..3 {
                    out[i + k] = (acc[k] / hits as f32).round().clamp(0.0, 255.0) as u8;
                }
                out[i + 3] = (hits * 255 / (N * N)) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_a_gem_with_clear_corners() {
        let px = rgba(64, GREEN);
        let alpha = |x: u32, y: u32| px[((y * 64 + x) * 4 + 3) as usize];
        assert_eq!(alpha(0, 0), 0, "corners stay transparent");
        assert_eq!(alpha(32, 32), 255, "the middle is solid");
        let g = &px[((32 * 64 + 32) * 4) as usize..][..3];
        assert!(g[1] > g[0] && g[1] > g[2], "green is green: {g:?}");
    }
}
