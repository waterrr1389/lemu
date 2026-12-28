//! A panel in a window of its own, for a second display. It shows the same
//! machine and takes the same keys; closing it puts the panel back.

use super::*;

pub struct Floating {
    studio: Entity<Studio>,
    panel: Panel,
    focus: FocusHandle,
    _watch: Subscription,
}

impl Floating {
    fn new(
        studio: Entity<Studio>,
        panel: Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        // Whatever changes the main window changes this one.
        let watch = cx.observe(&studio, |_, _, cx| cx.notify());
        // A key released in another window is never reported here.
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.studio.update(cx, |studio, cx| {
                    studio.release_keys();
                    cx.notify();
                });
            }
        })
        .detach();
        let owner = studio.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            owner
                .update(cx, |studio, cx| studio.take_back(panel, cx))
                .ok();
            true
        });
        Self {
            studio,
            panel,
            focus,
            _watch: watch,
        }
    }
}

impl Render for Floating {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (panel, focus) = (self.panel, self.focus.clone());
        let content = self
            .studio
            .update(cx, |studio, cx| studio.floating(panel, &focus, window, cx));
        frame::frame(content, window)
    }
}

/// How large a panel is when it leaves the main window.
fn first_size(panel: Panel) -> Size<Pixels> {
    let (width, height) = match panel {
        Panel::Console | Panel::Screen => (760., 520.),
        Panel::Memory => (640., 460.),
        _ => (500., 440.),
    };
    size(px(width), px(height))
}

impl Studio {
    /// Gives a panel a window of its own, at the pointer if the desktop lets
    /// windows be placed.
    pub(super) fn float(
        &mut self,
        panel: Panel,
        at: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.layout.floats(panel) {
            return;
        }
        self.layout.float(panel, true);
        let pointer = window.bounds().origin + at;
        let room = first_size(panel);
        let mut origin = pointer - point(px(60.), px(14.));
        // All of it on the display that the pointer is on.
        let displays = cx.displays().into_iter().map(|display| display.bounds());
        if let Some(area) = displays.into_iter().find(|area| area.contains(&pointer)) {
            origin.x = origin.x.min(area.right() - room.width).max(area.left());
            origin.y = origin.y.min(area.bottom() - room.height).max(area.top());
        }
        let bounds = Bounds::new(origin, room);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(280.), px(160.))),
            titlebar: Some(TitlebarOptions {
                title: Some(format!("{} - LeMU Studio", panel.title()).into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(8.))),
            }),
            window_decorations: Some(WindowDecorations::Client),
            window_background: WindowBackgroundAppearance::Transparent,
            app_id: Some("lemu-studio".into()),
            ..Default::default()
        };
        let owner = cx.entity();
        let opening = cx.open_window(options, move |window, cx| {
            cx.new(|cx| Floating::new(owner, panel, window, cx))
        });
        cx.spawn(async move |studio, cx| {
            let opened = opening.await;
            let note = |studio: &mut Studio, cx: &mut Context<Studio>| {
                match opened {
                    Ok(handle) if studio.layout.floats(panel) => {
                        studio.floats.push((panel, handle.into()));
                    }
                    // It was put back before its window was there.
                    Ok(handle) => cx.defer(move |cx| {
                        handle
                            .update(cx, |_, window, _| window.remove_window())
                            .ok();
                    }),
                    Err(error) => {
                        studio.layout.float(panel, false);
                        studio.message = Some(format!("No window for it: {error:#}").into());
                    }
                }
                cx.notify();
            };
            studio.update(cx, note).ok();
        })
        .detach();
        cx.notify();
    }

    /// Notes that the window of a panel is closing, and shows the panel in
    /// its group again.
    fn take_back(&mut self, panel: Panel, cx: &mut Context<Self>) {
        // Questions go back to the main window, and the menu of the tab that
        // goes with its window is no longer one.
        let gone = |(floating, window): &(Panel, AnyWindowHandle)| {
            *floating == panel && Some(window.window_id()) == self.at
        };
        if self.floats.iter().any(gone) {
            self.at = None;
            self.context = None;
        }
        self.floats.retain(|(floating, _)| *floating != panel);
        self.layout.float(panel, false);
        self.layout.show(panel);
        cx.notify();
    }

    /// Puts a panel back into the main window and closes its own.
    pub(super) fn dock(&mut self, panel: Panel, cx: &mut Context<Self>) {
        let windows = self
            .floats
            .iter()
            .filter(|(floating, _)| *floating == panel);
        let windows: Vec<_> = windows.map(|(_, window)| *window).collect();
        self.take_back(panel, cx);
        cx.defer(move |cx| {
            for window in windows {
                window
                    .update(cx, |_, window, _| window.remove_window())
                    .ok();
            }
        });
    }

    /// Brings the window of a panel to the front.
    pub(super) fn raise(&self, panel: Panel, cx: &mut Context<Self>) {
        let windows = self
            .floats
            .iter()
            .filter(|(floating, _)| *floating == panel);
        for window in windows.map(|(_, window)| *window) {
            cx.defer(move |cx| {
                window
                    .update(cx, |_, window, _| window.activate_window())
                    .ok();
            });
        }
    }

    /// Puts every panel back into the main window.
    pub(super) fn dock_all(&mut self, cx: &mut Context<Self>) {
        let panels: Vec<_> = self.floats.iter().map(|(panel, _)| *panel).collect();
        for panel in panels {
            self.dock(panel, cx);
        }
    }

    /// What the window of a panel shows.
    fn floating(
        &mut self,
        panel: Panel,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let here = window.window_handle().window_id();
        let (top, bottom) = frame::rounded_corners(window);
        self.settle(window, cx);
        let place = workbench::Place::Window { top, bottom };
        let body = self.framed(vec![panel], panel, place, cx);
        self.page(focus, cx)
            .when(bottom, |s| s.rounded_b(frame::RADIUS))
            .overflow_hidden()
            .child(body)
            .child(self.name_watcher(cx))
            .children((self.at == Some(here)).then(|| self.overlays(false, window, cx)))
    }
}
