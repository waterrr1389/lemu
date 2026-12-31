//! The room between the bars: code, and the groups of panels around it.

use super::{widgets::*, *};
use float::Away;
use layout::Group;
use lemu_studio::engine::session::RunId;
use timeline::Time;

/// Height of the line of tabs above a group.
pub const TABS: f32 = 28.;

/// A list of things to do with what the pointer is on.
pub struct ContextMenu {
    at: Point<Pixels>,
    items: Vec<(SharedString, Do)>,
}

#[derive(Clone)]
pub enum Do {
    Move(Panel, Group),
    Float(Panel),
    Maximize(Panel),
    Fold(Group),
    /// Gives the history a window of its own.
    FloatHistory,
    /// Puts the history back into the main window.
    DockHistory,
    /// Gives the history the main window, or the panels their place back.
    LargeHistory,
    /// A command, as its key would give it.
    Act(Action),
    /// Makes a run the present.
    Switch(RunId),
    /// Shows the code at an address.
    Code(u64),
    /// Puts a text where it can be pasted from.
    Copy(SharedString),
}

/// Where a panel is drawn.
#[derive(Clone, Copy, PartialEq)]
pub enum Place {
    Group(Group),
    /// Alone in the main window.
    Large,
    /// In a window of its own, whose upper and lower corners may be round.
    Window {
        top: bool,
        bottom: bool,
    },
}

/// What the pointer is on that does something with the mouse, for the
/// status bar to tell. Time tells it from where the pointer is over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointing {
    Split(Split),
    Tab,
    HistoryTitle,
}

impl<C: Shown> Studio<C> {
    /// Notes that the pointer is on something, or has left it.
    pub(super) fn point_at(&mut self, what: Pointing, inside: bool, cx: &mut Context<Self>) {
        let was = self.pointing;
        match inside {
            true => self.pointing = Some(what),
            false if was == Some(what) => self.pointing = None,
            false => {}
        }
        if self.pointing != was {
            cx.notify();
        }
    }
}

/// A tab on its way to another group, or out of the window.
struct DraggedTab(Panel);

/// The history on its way out of the window.
pub(super) struct DraggedHistory;

/// What follows the pointer meanwhile. It stays whole in the window: the
/// window cannot draw beyond itself, so where the pointer leaves it, it waits
/// at the edge and says what letting go out there does.
pub(super) struct Ghost {
    title: &'static str,
    /// Where the pointer took hold of what is dragged, from its corner.
    grab: Point<Pixels>,
    /// The window that it comes from, and that the pointer belongs to until it is
    /// let go. gpui draws this in every window that it draws meanwhile.
    from: AnyWindowHandle,
}

impl Ghost {
    pub(super) fn new(title: &'static str, grab: Point<Pixels>, window: &Window) -> Self {
        let from = window.window_handle();
        Self { title, grab, from }
    }
}

/// What the ghost says outside the window.
const OUT: &str = "a window of its own";
const GHOST_TEXT: Pixels = px(12.5);
const GHOST_HEIGHT: Pixels = px(24.);
/// Room inside the ghost beside the text, with the border, and between texts.
const GHOST_SIDES: Pixels = px(18.);
const GHOST_GAP: Pixels = px(6.);

impl Render for Ghost {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if window.window_handle() != self.from {
            return div();
        }
        let at = window.mouse_position();
        let room = frame::content_bounds(window);
        let out = !room.contains(&at);
        let width = |text: &'static str, weight: FontWeight| {
            let font = Font {
                weight,
                ..font(SANS)
            };
            let run = TextRun {
                len: text.len(),
                font,
                color: rgb(TEXT).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window
                .text_system()
                .shape_line(text.into(), GHOST_TEXT, &[run], None);
            line.width
        };
        let mut wide = width(self.title, FontWeight::MEDIUM) + GHOST_SIDES;
        if out {
            wide += GHOST_GAP + width(OUT, FontWeight::NORMAL);
        }
        // gpui draws it where the pointer took hold of it; this keeps it whole.
        let wanted = at - self.grab;
        let shift = place(wanted, size(wide, GHOST_HEIGHT), room) - wanted;
        div().relative().left(shift.x).top(shift.y).child(
            row()
                .debug_selector(|| "ghost".into())
                .h(GHOST_HEIGHT)
                .px_2()
                .gap(GHOST_GAP)
                .rounded_md()
                .bg(rgb(RAISED))
                .border_1()
                .border_color(rgb(if out { ACCENT } else { BORDER }))
                .shadow_md()
                .font_family(SANS)
                .text_size(GHOST_TEXT)
                .text_color(rgb(TEXT))
                .whitespace_nowrap()
                .child(div().font_weight(FontWeight::MEDIUM).child(self.title))
                .when(out, |s| {
                    s.child(
                        div()
                            .debug_selector(|| "ghost-out".into())
                            .text_color(rgb(ACCENT))
                            .child(OUT),
                    )
                }),
        )
    }
}

/// Where a box of `size` that would be at `wanted` is whole in `room`, a
/// little away from its edges.
fn place(wanted: Point<Pixels>, size: Size<Pixels>, room: Bounds<Pixels>) -> Point<Pixels> {
    const AWAY: Pixels = px(4.);
    let x = wanted.x.min(room.right() - AWAY - size.width);
    let y = wanted.y.min(room.bottom() - AWAY - size.height);
    point(x.max(room.left() + AWAY), y.max(room.top() + AWAY))
}

impl<C: Shown> Studio<C> {
    pub(super) fn open_menu(
        &mut self,
        at: Point<Pixels>,
        items: Vec<(SharedString, Do)>,
        cx: &mut Context<Self>,
    ) {
        self.context = (!items.is_empty()).then_some(ContextMenu { at, items });
        cx.notify();
    }

    fn do_it(&mut self, what: Do, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.context.take().map_or(Point::default(), |menu| menu.at);
        // What was pointed at may be gone, and nothing says that it left.
        self.pointing = None;
        let layout = self.layout.clone();
        match what {
            Do::Move(panel, group) => self.move_panel(panel, group, cx),
            Do::Float(panel) => self.float(Away::Panel(panel), at, window, cx),
            Do::FloatHistory => self.float(Away::History, at, window, cx),
            Do::DockHistory => self.dock(Away::History, cx),
            Do::LargeHistory => self.layout.maximize_history(),
            Do::Maximize(panel) => self.maximize(panel),
            Do::Fold(group) => self.layout.toggle_group(group),
            Do::Act(action) => self.act(action, cx),
            Do::Switch(run) => {
                if let Some(w) = &mut self.workspace {
                    w.leave_run(Command::Switch(run));
                }
            }
            Do::Code(addr) => self.show_code(addr, cx),
            Do::Copy(text) => self.copy(text.to_string(), cx),
        }
        if self.layout != layout {
            self.keep_layout();
        }
        cx.notify();
    }

    pub(super) fn context_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<C>> {
        let menu = self.context.as_ref()?;
        // Wherever it was asked for, all of it stays in the window. One that
        // is higher than a low window scrolls.
        let area = frame::content_size(window);
        let most = (f32::from(area.height) - 24.).max(0.);
        let (width, height) = (220., (8. + 26. * menu.items.len() as f32).min(most));
        let at = menu.at - frame::content_origin(window);
        let left = f32::from(at.x).min(f32::from(area.width) - width - 12.);
        let top = f32::from(at.y).min(f32::from(area.height) - height - 12.);
        let mut list = column()
            .id("context-menu")
            .debug_selector(|| "context-menu".into())
            .absolute()
            .left(px(left.max(0.)))
            .top(px(top.max(0.)))
            .w(px(width))
            .max_h(px(most))
            .overflow_y_scroll()
            .p_1()
            .rounded_md()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(BORDER))
            .shadow_lg()
            .occlude()
            // A press on a row is not one beside the menu, which closes it.
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation());
        for (i, (label, what)) in menu.items.iter().enumerate() {
            let what = what.clone();
            list = list.child(
                menu_row(("context", i), false)
                    .flex_shrink_0()
                    .debug_selector(move || format!("context-{i}"))
                    .child(div().min_w_0().truncate().child(label.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.do_it(what.clone(), window, cx);
                    })),
            );
        }
        let close =
            |this: &mut Self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.context = None;
                cx.notify();
            };
        Some(
            div()
                .id("context-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(close))
                .on_mouse_down(MouseButton::Right, cx.listener(close))
                .child(list),
        )
    }

    /// Writes the layout down for the next time, if there is a place for it.
    pub(super) fn keep_layout(&self) {
        if let Some(folder) = &self.settings {
            settings::write(folder, "layout", &self.layout.to_text());
        }
    }

    pub(super) fn split_handle(&self, split: Split, cx: &mut Context<Self>) -> Stateful<Div> {
        let vertical = split == Split::Side;
        let group = SharedString::from(format!("split-{}", split as usize));
        let handle = div()
            .id(("split", split as usize))
            .debug_selector(|| format!("{split:?}"))
            .group(group.clone())
            .absolute()
            .occlude()
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                this.point_at(Pointing::Split(split), *inside, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    // Twice gives the border back to the window. It starts no
                    // drag: what is shown is still the size just forgotten.
                    if e.click_count == 2 {
                        this.drag = None;
                        this.layout.reset(split);
                        this.keep_layout();
                        return cx.notify();
                    }
                    this.drag = Some(Drag {
                        split,
                        from: e.position,
                        size: match split {
                            // What is shown may be less than what is wanted.
                            Split::History => this.timeline_height(Time::Main),
                            Split::Side => this.shown.side,
                            Split::State => this.shown.state,
                            Split::Dock => this.shown.dock,
                        },
                    });
                    cx.notify();
                }),
            );
        // A border that can be dragged says so as soon as it is pointed at.
        let active = self.drag.as_ref().is_some_and(|d| d.split == split);
        let line = div()
            .bg(rgb(if active { ACCENT } else { LINE }))
            .group_hover(group, |s| s.bg(rgb(ACCENT)));
        // The line is thin, the part that can be grabbed is not.
        if vertical {
            handle
                .left(px(-3.))
                .top_0()
                .h_full()
                .w(px(7.))
                .cursor(CursorStyle::ResizeLeftRight)
                .child(line.ml(px(3.)).w(px(1.)).h_full())
        } else {
            handle
                .left_0()
                .top(px(-3.))
                .w_full()
                .h(px(7.))
                .cursor(CursorStyle::ResizeUpDown)
                .child(line.mt(px(3.)).h(px(1.)).w_full())
        }
    }

    pub(super) fn dragged(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            self.keep_layout();
            return cx.notify();
        }
        let by = event.position - drag.from;
        let change = match drag.split {
            Split::Side => -f32::from(by.x),
            Split::Dock | Split::History => -f32::from(by.y),
            Split::State => f32::from(by.y),
        };
        self.layout.resize(drag.split, drag.size + change);
        cx.notify();
    }

    /// Moves a panel to a group, from another one or from its own window.
    fn move_panel(&mut self, panel: Panel, group: Group, cx: &mut Context<Self>) {
        if self.layout.floats(panel) {
            self.dock(Away::Panel(panel), cx);
        }
        self.layout.move_to(panel, group);
    }

    /// The line of tabs of a group and the panel that is chosen in it.
    fn group(&self, group: Group, cx: &mut Context<Self>) -> Div {
        let Some(active) = self.layout.active(group) else {
            return column();
        };
        let tabs = self.layout.tabs(group).collect();
        self.framed(tabs, active, Place::Group(group), cx)
            .relative()
            .children(self.landing(group, cx))
    }

    /// Where a tab that is being dragged can be let go to join a group. It
    /// covers the group, and says so while the tab is over it.
    fn landing(&self, group: Group, cx: &mut Context<Self>) -> Option<Div> {
        let dragged = self.tab_drag?;
        if self.layout.group_of(dragged) == group {
            return None;
        }
        Some(
            row()
                .absolute()
                .inset_0()
                .justify_center()
                .bg(shade(ACCENT, 0x14))
                .border_1()
                .border_color(shade(ACCENT, 0x66))
                .drag_over::<DraggedTab>(|s, _, _, _| s.bg(shade(ACCENT, 0x40)))
                .on_drop(cx.listener(move |this, tab: &DraggedTab, _, cx| {
                    this.move_panel(tab.0, group, cx);
                    this.tab_drag = None;
                    this.keep_layout();
                    cx.notify();
                }))
                .child(
                    key_hint(format!("{} here", dragged.title()))
                        .h(px(22.))
                        .line_height(px(22.))
                        .px_2()
                        .text_size(px(12.)),
                ),
        )
    }

    /// The same for groups that are not in sight: bands at the edges where
    /// they would appear.
    fn edge_landings(&self, sizes: layout::Sizes, cx: &mut Context<Self>) -> Vec<Div> {
        let mut bands = vec![];
        if sizes.dock == 0. {
            let band = self.landing(Group::Dock, cx);
            bands.extend(band.map(|band| band.top_auto().right(px(sizes.side)).h(px(72.))));
        }
        let beside = [(Group::State, sizes.state), (Group::Inspect, sizes.inspect)];
        for (i, (group, size)) in beside.into_iter().enumerate() {
            if size > 0. {
                continue;
            }
            let band = self.landing(group, cx).map(|band| {
                let band = band.left_auto().w(px(96.));
                match (i, sizes.side > 0.) {
                    // Nothing is beside the code, so each has half of an edge.
                    (0, false) => band.bottom_auto().h_1_2(),
                    (_, false) => band.top_auto().h_1_2(),
                    // The other group has the column: a band at its end.
                    (0, true) => band.bottom_auto().h(px(72.)),
                    (_, true) => band.top_auto().h(px(72.)),
                }
            });
            bands.extend(band);
        }
        bands
    }

    pub(super) fn framed(
        &self,
        tabs: Vec<Panel>,
        active: Panel,
        place: Place,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut strip = row()
            .h(px(TABS))
            .flex_shrink_0()
            .pl_1()
            .pr(px(6.))
            .border_b_1()
            .border_color(rgb(LINE));
        for tab in tabs {
            strip = strip.child(self.tab(tab, tab == active, place, cx));
        }
        let there = self.layout.has(active);
        let hint = match there {
            true => self.panel_hint(active, cx),
            false => vec![],
        };
        // From the right, the most important first. What has no room goes to
        // a line that is not seen, whole: half a hint says something else.
        let hint = row()
            .flex_1()
            .min_w_0()
            .h(px(22.))
            .flex_row_reverse()
            .flex_wrap()
            .content_start()
            .overflow_hidden()
            .gap_x_3()
            .children(hint.into_iter().map(|part| {
                part.h(px(22.))
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    // One that is wider than all the room loses its end.
                    .max_w_full()
                    .truncate()
            }));
        strip = strip.child(row().flex_1().min_w_0().pl_3().pr_1().child(hint));
        // Not on the buttons: the line of a panel's own window moves it.
        let press = |_: &MouseDownEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
        strip = match place {
            Place::Window { .. } => strip
                .on_mouse_down(MouseButton::Left, |event, window, _| {
                    if event.click_count == 2 {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                })
                .child(
                    small_tool(("dock", active as usize), "dock")
                        .tooltip(tip("Put the panel back into the main window", ""))
                        .on_mouse_down(MouseButton::Left, press)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.dock(Away::Panel(active), cx)),
                        ),
                ),
            Place::Large | Place::Group(_) => {
                let large = place == Place::Large;
                strip.child(
                    small_tool(
                        ("maximize", active as usize),
                        if large { "restore" } else { "maximize" },
                    )
                    .tooltip(tip(
                        if large {
                            "Give the panel its place back"
                        } else {
                            "Give the panel the window"
                        },
                        "",
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.maximize(active);
                        cx.notify();
                    })),
                )
            }
        };
        if let Place::Group(group) = place {
            strip = strip.child(
                small_tool(("fold", group as usize), "fold")
                    .tooltip(tip("Fold these panels away", ""))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.layout.toggle_group(group);
                        this.keep_layout();
                        cx.notify();
                    })),
            );
        }
        // What a machine prints and shows stands on the ground of code.
        let ground = match active {
            Panel::Console | Panel::Screen => BG,
            _ => PANEL,
        };
        // What is painted here does not stand out of a round window.
        let (top, bottom) = match place {
            Place::Window { top, bottom } => (top, bottom),
            _ => (false, false),
        };
        column()
            .size_full()
            .bg(rgb(ground))
            .when(top, |s| s.rounded_t(frame::RADIUS))
            .when(bottom, |s| s.rounded_b(frame::RADIUS))
            .child(
                strip
                    .bg(rgb(PANEL))
                    .when(top, |s| s.rounded_t(frame::RADIUS)),
            )
            .child(match there {
                true => self.panel_body(active, cx),
                false => text("This machine has nothing to show here.", FAINT)
                    .p_3()
                    .into_any_element(),
            })
    }

    fn tab(&self, panel: Panel, on: bool, place: Place, cx: &mut Context<Self>) -> Stateful<Div> {
        let group = self.layout.group_of(panel);
        let studio = cx.weak_entity();
        row()
            .id(("tab", panel as usize))
            .debug_selector(|| format!("tab-{}", panel.title()))
            .relative()
            .h_full()
            .px_2()
            .cursor_pointer()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(if on { TEXT } else { MUTED }))
            .hover(|s| s.text_color(rgb(TEXT)))
            .child(panel.title())
            // Chosen is told by a line as well as by brightness.
            .when(on, |s| {
                s.child(
                    div()
                        .absolute()
                        .left_2()
                        .right_2()
                        .bottom(px(-1.))
                        .h(px(2.))
                        .bg(rgb(ACCENT)),
                )
            })
            .when(!matches!(place, Place::Window { .. }), |s| {
                // Dragging a tab takes its panel to another group, or out of
                // the window.
                s.on_hover(cx.listener(|this, inside: &bool, _, cx| {
                    this.point_at(Pointing::Tab, *inside, cx);
                }))
                .on_drag(DraggedTab(panel), move |tab, grab, window, cx| {
                    let panel = tab.0;
                    let begin = |this: &mut Studio<C>, cx: &mut Context<Studio<C>>| {
                        this.tab_drag = Some(panel);
                        cx.notify();
                    };
                    studio.update(cx, begin).ok();
                    cx.new(|_| Ghost::new(panel.title(), grab, window))
                })
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.show_panel(panel, cx);
                    if event.click_count() == 2 {
                        this.maximize(panel);
                    }
                    this.keep_layout();
                    cx.notify();
                }))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let floats = matches!(place, Place::Window { .. });
                    let others = Group::ALL.into_iter();
                    let others = others.filter(|other| floats || *other != group);
                    let to = |to: Group| {
                        let label = format!("Move to {}", to.title());
                        (label.into(), Do::Move(panel, to))
                    };
                    let mut items: Vec<_> = others.map(to).collect();
                    if floats {
                        return this.open_menu(event.position, items, cx);
                    }
                    items.push(("Move to a window of its own".into(), Do::Float(panel)));
                    let large = this.layout.maximized() == Some(panel);
                    items.push((
                        match large {
                            true => "Give it its place back".into(),
                            false => "Give it the window".into(),
                        },
                        Do::Maximize(panel),
                    ));
                    if !large {
                        items.push(("Fold these panels away".into(), Do::Fold(group)));
                    }
                    this.open_menu(event.position, items, cx);
                }),
            )
    }

    /// Follows a tab or the history that is being dragged to where it is let
    /// go. Outside the window, that gives it a window of its own.
    pub(super) fn tab_watcher(&self, cx: &mut Context<Self>) -> impl IntoElement + use<C> {
        let studio = cx.weak_entity();
        // Always there: a tab can be let go before the window is drawn again.
        let listen = move |_, (), window: &mut Window, _: &mut App| {
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                // The margin with the shadow is outside, as it looks.
                let area = frame::content_bounds(window);
                let at = event.position;
                let end = |this: &mut Studio<C>, cx: &mut Context<Studio<C>>| {
                    let away = match (this.tab_drag.take(), this.history_drag) {
                        (Some(panel), _) => Away::Panel(panel),
                        (None, true) => Away::History,
                        (None, false) => return,
                    };
                    this.history_drag = false;
                    if !area.contains(&at) {
                        this.float(away, at, window, cx);
                    }
                    cx.notify();
                };
                studio.update(cx, end).ok();
            });
        };
        canvas(|_, _, _| (), listen).absolute()
    }

    /// Brings a panel into sight, with what it needs to have something to show.
    pub(super) fn show_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.layout.show(panel);
        self.raise(Away::Panel(panel), cx);
        if panel == Panel::Screen
            && let Some(w) = &mut self.workspace
        {
            w.screen.ask_for();
        }
    }

    /// Gives a panel the window, or its place back. The screen takes the
    /// keyboard along, and gives it back.
    pub(super) fn maximize(&mut self, panel: Panel) {
        if panel == Panel::Screen
            && let Some(w) = &mut self.workspace
        {
            w.screen.ask_for();
            self.layout.have(panel, w.screen.is_used());
        }
        self.layout.maximize(panel);
        let large = self.layout.maximized() == Some(panel);
        if panel != Panel::Screen {
            return;
        }
        let Some(w) = &self.workspace else { return };
        if large && w.frame.state.has_keyboard() && !w.is_past() {
            self.typing = Typing::Screen;
        } else if !large && self.typing == Typing::Screen {
            self.release_keys();
            self.typing = Typing::Commands;
        }
    }

    fn panel_body(&self, panel: Panel, cx: &mut Context<Self>) -> AnyElement {
        let body = match panel {
            Panel::Console => self.console_panel(cx).into_any_element(),
            Panel::Memory => self.memory_panel(cx).into_any_element(),
            Panel::Screen => self.screen_panel(cx).into_any_element(),
            Panel::Registers | Panel::Float | Panel::Control => {
                self.registers_panel(panel, cx).into_any_element()
            }
            Panel::Value => self.value_panel(cx).into_any_element(),
            Panel::Calls => self.calls_panel(cx).into_any_element(),
            Panel::Stops => self.stops_panel(cx).into_any_element(),
        };
        // A bar beside what can be longer than its panel. Memory has no end
        // to measure a bar by, and a screen is shown whole.
        let scroll = match panel {
            Panel::Memory | Panel::Screen => None,
            Panel::Console => self.workspace.as_ref().and_then(|w| w.console.scrolled()),
            Panel::Value => Some(self.details.scrolled()),
            _ => Some(self.scrolls[panel as usize].clone()),
        };
        let bar = scroll.map(|scroll| scrollbar(panel.title(), scroll, self.grip.clone()));
        column()
            .relative()
            .flex_1()
            .child(body)
            .children(bar)
            .into_any_element()
    }

    /// What a panel says beside its tabs.
    fn panel_hint(&self, panel: Panel, cx: &mut Context<Self>) -> Vec<Div> {
        match panel {
            Panel::Console => self.console_hint(cx),
            Panel::Memory => self.memory_hint(),
            Panel::Screen => self.screen_hint(cx),
            _ => vec![],
        }
    }

    /// Brings panels in line with the machine. Every window does this, because
    /// one that nobody sees is not drawn.
    pub(super) fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &mut self.workspace else { return };
        // A screen has a panel once something is drawn on it or somebody asks
        // for it: most programs for a machine with a screen never use it.
        let was_used = w.screen.is_used();
        let used = w.update_screen(window, cx);
        let isa = w.isa;
        self.layout.have(Panel::Screen, used);
        let has_float = usize::from(isa.first_float) < isa.registers.len();
        self.layout.have(Panel::Float, has_float);
        // It comes into sight by itself, but not while somebody types to the
        // console: the next letters would be commands.
        if used && !was_used && self.typing != Typing::Console {
            self.layout.show(Panel::Screen);
        }
        // Keys go only to what is in sight.
        let hidden = match self.typing {
            Typing::Commands => false,
            Typing::Console => !self.layout.shows(Panel::Console),
            Typing::Screen => !self.layout.shows(Panel::Screen),
        };
        if hidden {
            self.release_keys();
            self.typing = Typing::Commands;
        }
    }

    pub(super) fn bench(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let area = frame::content_size(window);
        let fixed = toolbar::HEIGHT + toolbar::STATUS_HEIGHT;
        // However high the history is wanted, the code keeps some room,
        // unless the history is given all of it.
        self.history_room = f32::from(area.height) - fixed;
        self.history_limit = self.history_room - timeline::REST;
        let time = match self.workspace.is_some() {
            true => self.timeline_height(Time::Main),
            false => 0.,
        };
        let bars = fixed + time;
        let (width, height) = (f32::from(area.width), f32::from(area.height) - bars);
        if self.workspace.is_none() {
            return div().flex().flex_1().min_h_0().child(self.welcome(cx));
        }
        self.settle(window, cx);
        if self.layout.history_large() {
            return div();
        }
        if let Some(panel) = self.layout.maximized() {
            return div().flex().flex_1().min_h_0().child(self.framed(
                vec![panel],
                panel,
                Place::Large,
                cx,
            ));
        }
        let sizes = self.layout.sizes(width, height, time);
        self.shown = sizes;
        let mut left = column()
            .flex_1()
            .min_w_0()
            .child(self.code_panel(width - sizes.side, cx));
        if sizes.dock > 0. {
            left = left.child(
                div()
                    .relative()
                    .flex()
                    .flex_shrink_0()
                    .h(px(sizes.dock))
                    .child(self.group(Group::Dock, cx))
                    .child(self.split_handle(Split::Dock, cx)),
            );
        }
        let landings = self.edge_landings(sizes, cx);
        let bench = div().relative().flex().flex_1().min_h_0().child(left);
        if sizes.side == 0. {
            return bench.children(landings);
        }
        let mut side = column().relative().flex_shrink_0().w(px(sizes.side));
        if sizes.state > 0. {
            side = side.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .h(px(sizes.state))
                    .child(self.group(Group::State, cx)),
            );
        }
        if sizes.inspect > 0. {
            side = side.child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.group(Group::Inspect, cx))
                    .when(sizes.state > 0., |s| {
                        s.child(self.split_handle(Split::State, cx))
                    }),
            );
        }
        bench
            .child(side.child(self.split_handle(Split::Side, cx)))
            // Above the column, whose open group would take the drop.
            .children(landings)
    }
}

/// Follows the pointer wherever it is, not only over what lets it through.
pub(super) fn follow_drag<C: Shown>(cx: &mut Context<Studio<C>>) -> impl IntoElement + use<C> {
    let studio = cx.weak_entity();
    let listen = move |_, (), window: &mut Window, _: &mut App| {
        window.on_mouse_event({
            let studio = studio.clone();
            move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    studio.update(cx, |this, cx| this.dragged(event, cx)).ok();
                }
            }
        });
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                let end = |this: &mut Studio<C>, cx: &mut Context<Studio<C>>| {
                    this.drag = None;
                    this.keep_layout();
                    cx.notify();
                };
                studio.update(cx, end).ok();
            }
        });
    };
    canvas(|_, _, _| (), listen).absolute()
}

#[cfg(test)]
mod tests {
    use super::place;
    use gpui::{Bounds, point, px, size};

    #[test]
    fn a_ghost_is_kept_whole_in_the_window() {
        let room = Bounds::new(point(px(20.), px(20.)), size(px(400.), px(300.)));
        let ghost = size(px(100.), px(24.));
        // Where it fits, it stays where it would be.
        assert_eq!(
            place(point(px(50.), px(60.)), ghost, room),
            point(px(50.), px(60.))
        );
        // Beyond an edge, it waits at it, four pixels in.
        assert_eq!(
            place(point(px(-40.), px(60.)), ghost, room),
            point(px(24.), px(60.))
        );
        assert_eq!(
            place(point(px(380.), px(310.)), ghost, room),
            point(px(316.), px(292.))
        );
    }
}
