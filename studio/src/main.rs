mod ui;

use gpui::{prelude::*, *};
use std::process::ExitCode;
use ui::{Files, Studio};

const USAGE: &str = "\
Usage: lemu-studio [PROGRAM [DISK]] [--harts N] [--symbols FILE]... [--user-symbols FILE]...
       lemu-studio SAVED_RUN [--symbols FILE]... [--user-symbols FILE]...

  --harts N            a machine with N harts, from 1 to 8
  --symbols FILE       names of a kernel or firmware that the program loads
  --user-symbols FILE  names of a program that runs in processes";

fn main() -> ExitCode {
    let files = match Files::from_args(std::env::args_os().skip(1)) {
        Ok(files) => files,
        Err(problem) => {
            eprintln!("{problem}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    gpui_platform::application()
        .with_assets(ui::assets::Assets)
        .run(move |cx| {
            if let Err(error) = ui::assets::load_fonts(cx) {
                eprintln!("Cannot load the bundled fonts: {error:#}");
            }
            ui::learn_pointer(cx);
            let settings = ui::settings_folder();
            if let Some(folder) = &settings {
                ui::theme::remember_in(folder.join("theme"));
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
                        title: Some("LeMU Studio".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(14.), px(12.))),
                    }),
                    window_decorations: Some(WindowDecorations::Client),
                    window_background: WindowBackgroundAppearance::Transparent,
                    app_id: Some("lemu-studio".into()),
                    ..Default::default()
                },
                move |window, cx| {
                    let studio = cx.new(|cx| {
                        let mut studio = Studio::new(files, window, cx);
                        if let Some(folder) = settings {
                            studio.remember_in(folder);
                        }
                        studio
                    });
                    let owner = studio.downgrade();
                    // Panels in windows of their own do not outlive this one.
                    // It stays while Studio asks whether it may go.
                    window.on_window_should_close(cx, move |window, cx| {
                        owner
                            .update(cx, |studio, cx| studio.leave(window, cx))
                            .is_err()
                    });
                    studio
                },
            );
            cx.spawn(async move |_| {
                if let Err(error) = opening.await {
                    eprintln!("Cannot open LeMU Studio: {error:#}");
                    std::process::exit(1);
                }
            })
            .detach();
            cx.activate(true);
        });
    ExitCode::SUCCESS
}
