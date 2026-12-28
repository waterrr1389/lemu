use gpui::{App, AssetSource, SharedString};
use std::borrow::Cow;

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[
            $((concat!("icons/", $name, ".svg"),
               include_bytes!(concat!("../../assets/icons/", $name, ".svg")))),*
        ];
    };
}
icons![
    "start",
    "back",
    "forward",
    "end",
    "open",
    "search",
    "branch",
    "help",
    "fit",
    "undo",
    "close",
    "run",
    "run-back",
    "pause",
    "step",
    "over",
    "out",
    "reset",
    "minimize",
    "maximize",
    "restore",
    "fold",
    "dock",
    "over-back",
    "out-back",
    "panel-bottom",
    "panel-bottom-on",
    "panel-side",
    "panel-side-on",
    "down",
    "up",
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, data)| Cow::Borrowed(*data)))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| (*name).into())
            .collect())
    }
}

/// The window looks the same on every machine because both faces are bundled.
pub fn load_fonts(cx: &App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(vec![
        Cow::Borrowed(include_bytes!("../../assets/fonts/Inter-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../../assets/fonts/Inter-Medium.ttf")),
        Cow::Borrowed(include_bytes!("../../assets/fonts/Inter-SemiBold.ttf")),
        Cow::Borrowed(include_bytes!(
            "../../assets/fonts/JetBrainsMono-Regular.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../assets/fonts/JetBrainsMono-Medium.ttf"
        )),
    ])
}
