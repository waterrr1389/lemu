mod ui;

use gpui::{prelude::*, *};
use std::process::ExitCode;
use ui::Studio;

fn main() -> ExitCode {
    let path = std::env::args_os().nth(1);
    let example = path.is_none();
    let loaded = match &path {
        Some(path) => ui::load(std::path::Path::new(path)),
        None => Ok(ui::load_demo()),
    };
    let (program, traces) = match loaded {
        Ok(loaded) => loaded,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    gpui_platform::application()
        .with_assets(ui::assets::Assets)
        .run(move |cx| {
            if let Err(error) = ui::assets::load_fonts(cx) {
                eprintln!("Cannot load the bundled fonts: {error:#}");
            }
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit()
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1400.), px(900.)), cx);
            let opening = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(820.), px(560.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("RVBranch Studio".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(14.), px(14.))),
                    }),
                    window_decorations: Some(WindowDecorations::Client),
                    window_background: WindowBackgroundAppearance::Transparent,
                    app_id: Some("rvbranch-studio".into()),
                    ..Default::default()
                },
                move |window, cx| cx.new(|cx| Studio::new(program, traces, example, window, cx)),
            );
            cx.spawn(async move |_| {
                if let Err(error) = opening.await {
                    eprintln!("Cannot open RVBranch Studio: {error:#}");
                    std::process::exit(1);
                }
            })
            .detach();
            cx.activate(true);
        });
    ExitCode::SUCCESS
}
