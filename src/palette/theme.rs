//! Palette colour tokens (dark theme, `0xRRGGBB`) and the colour maths the
//! palette draws with: blending, WCAG contrast, and lightening a workspace
//! colour until it reads as text.

pub const BACKGROUND: u32 = 0x000000;
pub const BORDER: u32 = 0x3A3A3A;
pub const FIELD: u32 = 0x171717;
pub const SELECTION: u32 = 0x262626;
/// The selected item of a panel that does not have the keys.
pub const SELECTION_IDLE: u32 = 0x1A1A1A;
pub const PANEL: u32 = 0x0D0D0D;
pub const DIVIDER: u32 = 0x2A2A2A;
pub const PANEL_EDGE: u32 = 0x2E2E2E;
pub const TEXT: u32 = 0xF2F2F2;
pub const TEXT2: u32 = 0xB0B0B0;
pub const TEXT3: u32 = 0xA8A8A8;
pub const TEXT3B: u32 = 0x9D9D9D;
pub const TEXT4: u32 = 0x8F8F8F;
pub const CLOSED_TITLE: u32 = 0x9D9D9D;

fn channels(c: u32) -> [f64; 3] {
    [((c >> 16) & 0xFF) as f64, ((c >> 8) & 0xFF) as f64, (c & 0xFF) as f64]
}

/// `fg` over `bg` at opacity `t` (0 = all `bg`, 1 = all `fg`), per channel,
/// rounded.
pub fn blend(fg: u32, bg: u32, t: f64) -> u32 {
    let (f, b) = (channels(fg), channels(bg));
    let mix = |i: usize| (f[i] * t + b[i] * (1.0 - t)).round().clamp(0.0, 255.0) as u32;
    (mix(0) << 16) | (mix(1) << 8) | mix(2)
}

fn luminance(c: u32) -> f64 {
    let lin = |v: f64| {
        let s = v / 255.0;
        if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    let [r, g, b] = channels(c);
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/// WCAG 2 contrast ratio of two colours (1.0 to 21.0).
pub fn contrast(a: u32, b: u32) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `colour` as text on `fill`: unchanged when it has 4.5:1 contrast, else
/// lightened toward white in 5% steps until it does.
pub fn colour_text(colour: u32, fill: u32) -> u32 {
    let mut out = colour;
    for step in 1..=20 {
        if contrast(out, fill) >= 4.5 {
            break;
        }
        out = blend(0xFFFFFF, colour, step as f64 * 0.05);
    }
    out
}

/// A workspace colour toned down toward the background, for the palette's
/// tree lines.
pub fn faded(colour: u32) -> u32 {
    blend(colour, BACKGROUND, 0.45)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_text_keeps_passing_colours() {
        assert_eq!(colour_text(0x4C8DF6, 0x000000), 0x4C8DF6);
    }

    #[test]
    fn colour_text_lightens_navy() {
        let out = colour_text(0x3355B5, 0x000000);
        assert_eq!(out, 0x5C77C4);
        assert!(contrast(out, 0) >= 4.5);
    }

    #[test]
    fn colour_text_lightens_all_failing_pool_colours() {
        for c in [0xA8323A, 0x2D7D46, 0x3355B5, 0x7B5CD6] {
            let out = colour_text(c, 0);
            assert!(contrast(out, 0) >= 4.5, "{c:06X}");
            assert_ne!(out, c);
        }
    }

    #[test]
    fn contrast_known_values() {
        assert!((contrast(0x9D9D9D, 0) - 7.74).abs() < 0.01);
        assert!((contrast(0x8F8F8F, 0) - 6.49).abs() < 0.01);
    }

    #[test]
    fn faded_blends_toward_background() {
        assert_eq!(faded(0xFFFFFF), 0x737373);
    }
}
