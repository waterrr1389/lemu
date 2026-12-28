//! Colours, fonts and metrics shared by every view.

use gpui::{Hsla, Rgba};
use std::cell::Cell;

pub const SANS: &str = "Inter";
pub const MONO: &str = "JetBrains Mono";

/// Behind code, which gets the darkest and calmest ground.
pub const BG: u32 = 0x0d0e10;
pub const PANEL: u32 = 0x131418;
pub const RAISED: u32 = 0x1d1f24;
pub const HOVER: u32 = 0x1a1c20;
pub const LINE: u32 = 0x212329;
pub const TEXT: u32 = 0xe0e2e7;
pub const MUTED: u32 = 0x949aa5;
pub const FAINT: u32 = 0x6d727d;
/// Zeros and other digits that carry no news.
pub const GHOST: u32 = 0x41454e;
pub const ACCENT: u32 = 0x8a94f0;
pub const ACCENT_BG: u32 = 0x2a2d4a;
/// What the instruction at the playhead just wrote.
pub const CHANGED: u32 = 0xe6b862;
pub const CHANGED_BG: u32 = 0x2e2719;
pub const ERROR: u32 = 0xec6f68;
pub const OK: u32 = 0x6cc198;
pub const INPUT: u32 = 0x5fb9d3;

/// Identifies a run everywhere it appears: its track, its values, its name.
const RUNS: [u32; 6] = [0x8fb0dc, 0xe0935f, 0x7cc0a4, 0xc094dd, 0xd9c46c, 0xe08aa8];

thread_local! {
    /// Whether the window is under water. Views are drawn on one thread.
    static DEEP: Cell<bool> = const { Cell::new(false) };
}

/// Lets the window sink to the depth of LeMU, or come up again.
pub fn dive() {
    DEEP.set(!DEEP.get());
}

pub fn is_deep() -> bool {
    DEEP.get()
}

/// A colour of the theme as it looks at the present depth.
pub fn rgb(color: u32) -> Rgba {
    match is_deep() {
        true => sunken(color),
        false => gpui::rgb(color),
    }
}

/// Water swallows red first. Only greys change, so what a colour means stays.
fn sunken(color: u32) -> Rgba {
    match color {
        ACCENT => return gpui::rgb(0x58cfe0),
        ACCENT_BG => return gpui::rgb(0x0f3d56),
        _ => {}
    }
    let dry = gpui::rgb(color);
    let is_grey = dry.b >= dry.r && dry.b - dry.r < 0.1;
    if !is_grey {
        return dry;
    }
    Rgba {
        r: dry.r * (0.35 + 0.6 * dry.r),
        g: (dry.g * 1.02 + 0.02).min(1.),
        b: (dry.b * 1.1 + 0.06).min(1.),
        a: dry.a,
    }
}

pub fn run_color(run: usize) -> Rgba {
    rgb(RUNS[run % RUNS.len()])
}

pub fn alpha(color: impl Into<Hsla>, a: f32) -> Hsla {
    let mut color = color.into();
    color.a *= a;
    color
}

pub fn shade(color: u32, a: u8) -> Rgba {
    Rgba {
        a: f32::from(a) / 255.,
        ..rgb(color)
    }
}

/// How time in a function is drawn: its fill and its name.
#[derive(Clone, Copy)]
pub struct Tint {
    pub fill: Hsla,
    pub text: Hsla,
}

/// Colours of the n-th function. All share one perceived lightness, so none
/// looks more important, and successive functions get distant hues. Green,
/// amber and red are left for outcomes and changes.
pub fn function_tint(n: usize) -> Tint {
    let hue = 205. + (n as f32 * 0.618_034).fract() * 150.;
    Tint {
        fill: oklch(0.42, 0.078, hue),
        text: oklch(0.93, 0.03, hue),
    }
}

/// For time in code without a name.
pub fn neutral_tint() -> Tint {
    Tint {
        fill: oklch(0.29, 0.012, 265.),
        text: oklch(0.78, 0.012, 265.),
    }
}

/// Oklch, in which equal lightness looks equally light. `hue` is in degrees.
fn oklch(lightness: f32, chroma: f32, hue: f32) -> Hsla {
    let (b, a) = hue.to_radians().sin_cos();
    let (a, b) = (a * chroma, b * chroma);
    let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let encode = |x: f32| {
        let x = x.clamp(0., 1.);
        if x <= 0.003_130_8 {
            12.92 * x
        } else {
            1.055 * x.powf(1. / 2.4) - 0.055
        }
    };
    Rgba {
        r: encode(4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s),
        g: encode(-1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s),
        b: encode(-0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s),
        a: 1.,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brightness(color: Rgba) -> f32 {
        let linear = |x: f32| match x <= 0.040_45 {
            true => x / 12.92,
            false => ((x + 0.055) / 1.055).powf(2.4),
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    /// As WCAG measures it.
    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (a, b) = (brightness(a) + 0.05, brightness(b) + 0.05);
        a.max(b) / a.min(b)
    }

    #[test]
    fn everything_stays_readable_under_water() {
        for color in [TEXT, MUTED, ACCENT, CHANGED, ERROR, OK, INPUT] {
            for ground in [BG, PANEL, RAISED, HOVER] {
                let contrast = contrast(sunken(color), sunken(ground));
                assert!(contrast >= 4.5, "{color:06x} on {ground:06x}: {contrast}");
            }
        }
        for color in [CHANGED, ERROR, OK, INPUT] {
            assert_eq!(sunken(color), gpui::rgb(color));
        }
    }
}
