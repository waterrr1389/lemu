//! A panel or the history in a window of its own, for a second display. It
//! shows the same machine and takes the same keys; closing it puts what it
//! shows back.

use super::*;

/// What can have a window of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Away {
    Panel(Panel),
    History,
}

impl Away {
    fn title(self) -> &'static str {
        match self {
            Away::Panel(panel) => panel.title(),
            Away::History => "History",
        }
    }

    /// How large it is when it leaves the main window.
    fn first_size(self) -> Size<Pixels> {
        let (width, height) = match self {
            Away::Panel(Panel::Console | Panel::Screen) => (760., 520.),
            Away::Panel(Panel::Memory) => (640., 460.),
            Away::Panel(_) => (500., 440.),
            Away::History => (1000., 340.),
        };
        size(px(width), px(height))
    }
}

pub struct Floating<C: Shown> {
    studio: Entity<Studio<C>>,
    away: Away,
    focus: FocusHandle,
    /// What part of the window takes the pointer.
    reach: Rc<frame::Reach>,
    _watch: Subscription,
}

impl<C: Shown> Floating<C> {
    fn new(
        studio: Entity<Studio<C>>,
        away: Away,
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
                .update(cx, |studio, cx| studio.take_back(away, cx))
                .ok();
            true
        });
        Self {
            studio,
            away,
            focus,
            reach: Rc::default(),
            _watch: watch,
        }
    }
}

impl<C: Shown> Render for Floating<C> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (away, focus) = (self.away, self.focus.clone());
        let content = self
            .studio
            .update(cx, |studio, cx| studio.floating(away, &focus, window, cx));
        frame::frame(content, window, &self.reach)
    }
}

impl<C: Shown> Studio<C> {
    /// Whether something has a window of its own.
    pub(super) fn is_away(&self, away: Away) -> bool {
        match away {
            Away::Panel(panel) => self.layout.floats(panel),
            Away::History => self.layout.history_floats(),
        }
    }

    fn set_away(&mut self, away: Away, floating: bool) {
        match away {
            Away::Panel(panel) => self.layout.float(panel, floating),
            Away::History => self.layout.float_history(floating),
        }
    }

    /// Gives a panel or the history a window of its own, at the pointer if
    /// the desktop lets windows be placed.
    pub(super) fn float(
        &mut self,
        away: Away,
        at: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_away(away) {
            return;
        }
        self.set_away(away, true);
        // What it was dragged by is gone, and nothing says that it left.
        self.pointing = None;
        let pointer = window.bounds().origin + at;
        let room = away.first_size();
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
                title: Some(format!("{} - LeMU Studio", away.title()).into()),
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
            cx.new(|cx| Floating::new(owner, away, window, cx))
        });
        cx.spawn(async move |studio, cx| {
            let opened = opening.await;
            let note = |studio: &mut Studio<C>, cx: &mut Context<Studio<C>>| {
                match opened {
                    Ok(handle) if studio.is_away(away) => {
                        studio.floats.push((away, handle.into()));
                    }
                    // It was put back before its window was there.
                    Ok(handle) => cx.defer(move |cx| {
                        handle
                            .update(cx, |_, window, _| window.remove_window())
                            .ok();
                    }),
                    Err(error) => {
                        studio.set_away(away, false);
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

    /// Notes that the window of a panel or the history is closing, and shows
    /// it in the main window again.
    fn take_back(&mut self, away: Away, cx: &mut Context<Self>) {
        // Questions go back to the main window, and a menu that goes with its
        // window is no longer one.
        let gone = |(floating, window): &(Away, AnyWindowHandle)| {
            *floating == away && Some(window.window_id()) == self.at
        };
        if self.floats.iter().any(gone) {
            self.at = None;
            self.context = None;
        }
        self.floats.retain(|(floating, _)| *floating != away);
        self.set_away(away, false);
        match away {
            Away::Panel(panel) => self.layout.show(panel),
            Away::History => {
                self.layout.history_open = true;
                // What was pointed at or dragged there is not here.
                self.hover = None;
                self.time_drag = None;
            }
        }
        cx.notify();
    }

    /// Puts a panel or the history back into the main window and closes its
    /// own.
    pub(super) fn dock(&mut self, away: Away, cx: &mut Context<Self>) {
        let windows = self.floats.iter().filter(|(floating, _)| *floating == away);
        let windows: Vec<_> = windows.map(|(_, window)| *window).collect();
        self.take_back(away, cx);
        cx.defer(move |cx| {
            for window in windows {
                window
                    .update(cx, |_, window, _| window.remove_window())
                    .ok();
            }
        });
    }

    /// Brings the window of a panel or of the history to the front.
    pub(super) fn raise(&self, away: Away, cx: &mut Context<Self>) {
        let windows = self.floats.iter().filter(|(floating, _)| *floating == away);
        for window in windows.map(|(_, window)| *window) {
            cx.defer(move |cx| {
                window
                    .update(cx, |_, window, _| window.activate_window())
                    .ok();
            });
        }
    }

    /// Puts everything back into the main window.
    pub(super) fn dock_all(&mut self, cx: &mut Context<Self>) {
        let away: Vec<_> = self.floats.iter().map(|(away, _)| *away).collect();
        for away in away {
            self.dock(away, cx);
        }
    }

    /// What the window of a panel or of the history shows.
    fn floating(
        &mut self,
        away: Away,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let here = window.window_handle().window_id();
        let (top, bottom) = frame::rounded_corners(window);
        self.settle(window, cx);
        let body = match away {
            Away::Panel(panel) => {
                let place = workbench::Place::Window { top, bottom };
                self.framed(vec![panel], panel, place, cx)
            }
            Away::History => {
                let height = f32::from(frame::content_size(window).height);
                self.own_history = (height - workbench::TABS).max(0.);
                self.history_window(top, cx)
            }
        };
        self.page(focus, cx)
            .when(bottom, |s| s.rounded_b(frame::RADIUS))
            .overflow_hidden()
            .child(body)
            .child(self.name_watcher(cx))
            .children((self.at == Some(here)).then(|| self.overlays(false, window, cx)))
    }
}
