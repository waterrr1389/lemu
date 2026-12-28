//! Colours, fonts and metrics shared by every view.
//!
//! A view names what a colour is for, a [`Tone`], and the theme in use says
//! which colour that is. Text that carries data has a contrast of at least
//! 4.5 to 1 on every ground it is drawn on; the tests keep it so.

use gpui::{Hsla, Rgba};
use std::{
    cell::{Cell, RefCell},
    io,
    path::{Path, PathBuf},
};

pub const SANS: &str = "Inter";
pub const MONO: &str = "JetBrains Mono";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
    /// The depth of LeMU, which no list of themes offers.
    Deep,
}

impl Theme {
    /// As it is written where the choice is kept.
    fn name(self) -> &'static str {
        match self {
            Theme::Dark | Theme::Deep => "dark",
            Theme::Light => "light",
        }
    }
}

macro_rules! roles {
    ($($(#[$note:meta])* $role:ident: $dark:literal $light:literal $deep:literal;)*) => {
        /// What a colour is for.
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Tone {
            $($(#[$note])* $role,)*
        }

        impl Tone {
            const fn hex(self, theme: Theme) -> u32 {
                let (dark, light, deep) = match self {
                    $(Tone::$role => ($dark, $light, $deep),)*
                };
                match theme {
                    Theme::Dark => dark,
                    Theme::Light => light,
                    Theme::Deep => deep,
                }
            }
        }
    };
}

// Dark, light, and under water. Water swallows red first: there the greys turn
// blue, while the colours that mean something stay what they are.
roles! {
    /// Behind code and what a machine prints or shows: the calmest ground.
    BG: 0x181a1f 0xfcfcfd 0x0a2031;
    /// Behind everything else.
    PANEL: 0x202329 0xf2f4f7 0x0e293c;
    /// Under the pointer. Even the faintest data stays readable on it.
    HOVER: 0x292d35 0xe9ecf0 0x113249;
    /// A row that is chosen without being the place of the machine.
    SELECTED: 0x313640 0xdde2e9 0x163a53;
    /// What can be pressed, and what floats above a panel.
    RAISED: 0x2f343e 0xe2e6eb 0x173c56;
    RAISED_HOVER: 0x394050 0xd6dbe2 0x1c4667;
    PRESSED: 0x444b5a 0xc8ced7 0x235272;
    /// Between panels and between parts of one.
    LINE: 0x3b414d 0xd3d8df 0x1d4764;
    /// Around what floats and around what is typed into.
    BORDER: 0x4d5564 0xb4bcc7 0x295c7d;
    TEXT: 0xe6edf3 0x1f2328 0xcdf7ff;
    /// Labels and explanations.
    MUTED: 0xb6bfcc 0x454d59 0x8ec8f0;
    /// Addresses, hints and what is said in passing.
    FAINT: 0x9da9ba 0x57606c 0x79b7e0;
    /// Zeros and encodings: data that is seldom news, but data.
    GHOST: 0x8995a5 0x626b77 0x63a4cc;
    /// What cannot be used now.
    DISABLED: 0x687182 0x858e9b 0x3f789c;
    /// Where the machine is, what is selected, and what leads elsewhere.
    ACCENT: 0x79b8ff 0x0a5fc4 0x58cfe0;
    ACCENT_BG: 0x243b5c 0xd3e4fa 0x0e435d;
    /// Text being replaced by what is typed.
    MARKED: 0x324d78 0xb3d0f7 0x16536d;
    /// What the instruction at the playhead just wrote, and the past.
    CHANGED: 0xe5b567 0x835500 0xe5b567;
    CHANGED_BG: 0x40351f 0xf8ebc4 0x3d3a26;
    /// Text on a flag of the colour of the past.
    ON_CHANGED: 0x181a1f 0xffffff 0x0a2031;
    ERROR: 0xf08080 0xb3232f 0xf08080;
    ERROR_BG: 0x4a2529 0xfadadb 0x462c3a;
    OK: 0x7bc99c 0x146c2e 0x7bc99c;
    /// What came from outside.
    INPUT: 0x70c5d8 0x0a6a7c 0x70c5d8;
    /// Names of instructions, so that a column of them reads apart from
    /// operands without borrowing the colour of a state.
    MNEMONIC: 0xc3a6f5 0x6f3fb8 0xc3a6f5;
    /// Dims the window behind a sheet.
    SCRIM: 0x0b0c0f 0x353b45 0x020d16;
}

pub use Tone::*;

/// Identifies a run everywhere it appears: its track, its values, its name.
const RUNS: [[u32; 6]; 2] = [
    [0x8fb0dc, 0xe0935f, 0x7cc0a4, 0xc094dd, 0xd9c46c, 0xe08aa8],
    [0x2f5f9e, 0xa24e12, 0x1f6f55, 0x7b3fa8, 0x7a6400, 0xa83265],
];

thread_local! {
    // Views are drawn on one thread.
    /// The theme chosen from the list.
    static CHOSEN: Cell<Theme> = const { Cell::new(Theme::Dark) };
    /// Whether the window is under water.
    static DEEP: Cell<bool> = const { Cell::new(false) };
    /// The file that keeps the choice. Without one, nothing is kept.
    static KEPT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

pub fn current() -> Theme {
    match is_deep() {
        true => Theme::Deep,
        false => CHOSEN.get(),
    }
}

/// Changes the theme at once and for the next time. The choice holds even if
/// it could not be written down.
pub fn choose(theme: Theme) -> io::Result<()> {
    CHOSEN.set(theme);
    DEEP.set(false);
    KEPT.with_borrow(|file| match file {
        Some(file) => keep(file, theme),
        None => Ok(()),
    })
}

/// Takes up the theme chosen last time, and keeps later choices in `file`.
pub fn remember_in(file: PathBuf) {
    let kept = std::fs::read_to_string(&file).unwrap_or_default();
    CHOSEN.set(match kept.trim() {
        "light" => Theme::Light,
        _ => Theme::Dark,
    });
    KEPT.set(Some(file));
}

fn keep(file: &Path, theme: Theme) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(file, format!("{}\n", theme.name()))
}

/// The file in which Studio remembers the theme, where the desktop wants
/// such files.
pub fn settings_file() -> Option<PathBuf> {
    let var = |name: &str| {
        let path = PathBuf::from(std::env::var_os(name)?);
        path.is_absolute().then_some(path)
    };
    let folder = if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support")
    } else if cfg!(windows) {
        var("APPDATA")?
    } else {
        var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))?
    };
    Some(folder.join("lemu-studio").join("theme"))
}

/// Lets the window sink to the depth of LeMU, or come up again to the theme
/// it had.
pub fn dive() {
    DEEP.set(!DEEP.get());
}

pub fn is_deep() -> bool {
    DEEP.get()
}

/// The colour of a role in the theme in use.
pub fn rgb(role: Tone) -> Rgba {
    gpui::rgb(role.hex(current()))
}

pub fn run_color(run: usize) -> Rgba {
    let runs = &RUNS[usize::from(current() == Theme::Light)];
    gpui::rgb(runs[run % runs.len()])
}

pub fn alpha(color: impl Into<Hsla>, a: f32) -> Hsla {
    let mut color = color.into();
    color.a *= a;
    color
}

pub fn shade(role: Tone, a: u8) -> Rgba {
    Rgba {
        a: f32::from(a) / 255.,
        ..rgb(role)
    }
}

/// How much of [`PANEL`] covers the past that a branch shares with its parent.
pub const VEIL: u8 = 0xb8;

/// What is laid over the window behind a sheet.
pub fn scrim() -> Rgba {
    shade(
        SCRIM,
        match current() {
            Theme::Light => 0x66,
            Theme::Dark | Theme::Deep => 0x90,
        },
    )
}

/// How time in a function is drawn. The colours follow the theme in use.
#[derive(Clone, Copy)]
pub struct Tint {
    /// In degrees. Code without a name has none.
    hue: Option<f32>,
}

impl Tint {
    /// Lightness and chroma of the bar and of the name on it, and their hue.
    fn oklch(self, theme: Theme) -> ([f32; 2], [f32; 2], f32) {
        match (self.hue, theme) {
            (Some(hue), Theme::Light) => ([0.86, 0.06], [0.3, 0.07], hue),
            (Some(hue), Theme::Dark | Theme::Deep) => ([0.42, 0.078], [0.93, 0.03], hue),
            // Code without a name is as grey as the theme is.
            (None, Theme::Dark) => ([0.33, 0.012], [0.8, 0.012], 265.),
            (None, Theme::Light) => ([0.88, 0.008], [0.4, 0.012], 265.),
            (None, Theme::Deep) => ([0.38, 0.04], [0.85, 0.03], 240.),
        }
    }

    pub fn fill(self) -> Hsla {
        let ([lightness, chroma], _, hue) = self.oklch(current());
        oklch(lightness, chroma, hue).into()
    }

    pub fn text(self) -> Hsla {
        let (_, [lightness, chroma], hue) = self.oklch(current());
        oklch(lightness, chroma, hue).into()
    }
}

/// Colours of the n-th function. All share one perceived lightness, so none
/// looks more important, and successive functions get distant hues. Green,
/// amber and red are left for outcomes and changes.
pub fn function_tint(n: usize) -> Tint {
    Tint {
        hue: Some(205. + (n as f32 * 0.618_034).fract() * 150.),
    }
}

/// For time in code without a name.
pub fn neutral_tint() -> Tint {
    Tint { hue: None }
}

/// Oklch, in which equal lightness looks equally light. `hue` is in degrees.
fn oklch(lightness: f32, chroma: f32, hue: f32) -> Rgba {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEMES: [Theme; 3] = [Theme::Dark, Theme::Light, Theme::Deep];

    fn show(theme: Theme) {
        DEEP.set(theme == Theme::Deep);
        if theme != Theme::Deep {
            CHOSEN.set(theme);
        }
        assert_eq!(current(), theme);
    }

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

    /// What is seen of a translucent colour on an opaque ground.
    fn over(top: Rgba, ground: Rgba) -> Rgba {
        let mix = |top_part: f32, ground_part: f32| top_part * top.a + ground_part * (1. - top.a);
        Rgba {
            r: mix(top.r, ground.r),
            g: mix(top.g, ground.g),
            b: mix(top.b, ground.b),
            a: 1.,
        }
    }

    /// Rows of code, registers and memory in every state they can be in.
    const ROWS: [Tone; 7] = [BG, PANEL, HOVER, SELECTED, ACCENT_BG, CHANGED_BG, ERROR_BG];

    /// Text, the grounds it is written on, and the least contrast it needs
    /// there: 7 for what is read all day, 4.5 for all other text, 3 for marks
    /// that are shapes.
    const TEXTS: &[(Tone, &[Tone], f32)] = &[
        (TEXT, &ROWS, 7.),
        (TEXT, &[RAISED, RAISED_HOVER, PRESSED, MARKED], 7.),
        (MUTED, &[BG, PANEL], 7.),
        (
            MUTED,
            &[HOVER, SELECTED, RAISED, RAISED_HOVER, ACCENT_BG],
            4.5,
        ),
        // Icons of buttons that are held down.
        (MUTED, &[PRESSED], 3.),
        (FAINT, &ROWS, 4.5),
        (FAINT, &[RAISED], 4.5),
        // Zeros and encodings turn FAINT where a row is marked.
        (GHOST, &[BG, PANEL, HOVER], 4.5),
        (DISABLED, &[BG, PANEL], 3.),
        (ACCENT, &[BG, PANEL, HOVER], 4.5),
        (ACCENT, &[ACCENT_BG, RAISED], 3.),
        (
            CHANGED,
            &[BG, PANEL, HOVER, SELECTED, ACCENT_BG, CHANGED_BG],
            4.5,
        ),
        (ERROR, &[BG, PANEL, SELECTED], 4.5),
        // The dot of a breakpoint.
        (ERROR, &ROWS, 3.),
        (OK, &[PANEL, SELECTED], 4.5),
        (INPUT, &[BG, PANEL, HOVER, SELECTED], 4.5),
        (MNEMONIC, &ROWS, 4.5),
        (ON_CHANGED, &[CHANGED], 4.5),
    ];

    #[test]
    fn text_is_readable_on_every_ground_in_every_theme() {
        for theme in THEMES {
            show(theme);
            for &(text, grounds, least) in TEXTS {
                for &ground in grounds {
                    let contrast = contrast(rgb(text), rgb(ground));
                    assert!(
                        contrast >= least,
                        "{theme:?}: {text:?} on {ground:?} has {contrast:.2}, needs {least}"
                    );
                }
            }
        }
    }

    #[test]
    fn values_of_runs_are_readable_in_the_colour_of_their_run() {
        for theme in THEMES {
            show(theme);
            for run in 0..RUNS[0].len() {
                // Values are written in it; on the row of the run it is a mark.
                for (ground, least) in [(PANEL, 4.5), (HOVER, 4.5), (SELECTED, 3.)] {
                    let contrast = contrast(run_color(run), rgb(ground));
                    assert!(contrast >= least, "{theme:?}: run {run} on {ground:?}");
                }
            }
        }
    }

    #[test]
    fn names_on_the_timeline_are_readable() {
        for theme in THEMES {
            show(theme);
            let tints = (0..400).map(function_tint).chain([neutral_tint()]);
            for (n, tint) in tints.enumerate() {
                let fill: Rgba = tint.fill().into();
                let name = contrast(tint.text().into(), fill);
                assert!(name >= 4.5, "{theme:?}: name on bar {n} has {name:.2}");
                // The past that a branch shares with its parent.
                let veiled = over(shade(PANEL, VEIL), fill);
                let name = contrast(rgb(FAINT), veiled);
                assert!(
                    name >= 4.5,
                    "{theme:?}: name on veiled bar {n} has {name:.2}"
                );
                // A bar is told from the track it lies on and from the panel.
                assert!(contrast(fill, rgb(PANEL)) >= 1.25, "{theme:?}: bar {n}");
            }
        }
    }

    #[test]
    fn states_are_told_from_their_surroundings() {
        // (what, on what, least contrast)
        let steps = [
            (PANEL, BG, 1.05),
            (HOVER, BG, 1.12),
            (HOVER, PANEL, 1.07),
            (SELECTED, HOVER, 1.07),
            (SELECTED, PANEL, 1.15),
            (ACCENT_BG, BG, 1.2),
            (ACCENT_BG, PANEL, 1.15),
            (CHANGED_BG, BG, 1.15),
            (ERROR_BG, BG, 1.15),
            (RAISED, PANEL, 1.12),
            (RAISED_HOVER, RAISED, 1.1),
            (PRESSED, RAISED_HOVER, 1.1),
            (MARKED, BG, 1.5),
            (LINE, PANEL, 1.25),
            (LINE, BG, 1.25),
            (BORDER, PANEL, 1.6),
            // The border of the field that has the keyboard, and the caret.
            (ACCENT, BG, 3.),
            (ACCENT, PANEL, 3.),
        ];
        for theme in THEMES {
            show(theme);
            for (state, ground, least) in steps {
                let contrast = contrast(rgb(state), rgb(ground));
                assert!(
                    contrast >= least,
                    "{theme:?}: {state:?} on {ground:?} has {contrast:.2}, needs {least}"
                );
            }
        }
    }

    #[test]
    fn a_choice_is_kept_for_the_next_time() {
        let folder = std::env::temp_dir().join(format!("lemu-theme-{}", std::process::id()));
        let file = folder.join("settings").join("theme");
        // Nothing has been chosen yet, and there is no folder to keep it in.
        remember_in(file.clone());
        assert_eq!(current(), Theme::Dark);
        choose(Theme::Light).unwrap();
        assert_eq!(current(), Theme::Light);
        CHOSEN.set(Theme::Dark);
        remember_in(file.clone());
        assert_eq!(current(), Theme::Light);

        // A dive is no choice: the window comes up where it went down.
        dive();
        assert_eq!(current(), Theme::Deep);
        remember_in(file.clone());
        dive();
        assert_eq!(current(), Theme::Light);
        dive();
        choose(Theme::Dark).unwrap();
        assert_eq!(current(), Theme::Dark);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "dark\n");

        // What nobody understands is the default.
        std::fs::write(&file, "sepia").unwrap();
        remember_in(file);
        assert_eq!(current(), Theme::Dark);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
