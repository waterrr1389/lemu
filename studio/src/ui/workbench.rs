//! The room between the bars: code, and the groups of panels around it.

use super::{widgets::*, *};
use layout::Group;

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
    Maximize(Panel),
    Fold(Group),
}

impl Studio {
    pub(super) fn open_menu(
        &mut self,
        at: Point<Pixels>,
        items: Vec<(SharedString, Do)>,
        cx: &mut Context<Self>,
    ) {
        self.context = (!items.is_empty()).then_some(ContextMenu { at, items });
        cx.notify();
    }

    fn do_it(&mut self, what: Do, cx: &mut Context<Self>) {
        self.context = None;
        match what {
            Do::Move(panel, group) => self.layout.move_to(panel, group),
            Do::Maximize(panel) => self.maximize(panel),
            Do::Fold(group) => self.layout.toggle_group(group),
        }
        self.keep_layout();
        cx.notify();
    }

    pub(super) fn context_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let menu = self.context.as_ref()?;
        let (width, height) = (220., 8. + 26. * menu.items.len() as f32);
        // Wherever it was asked for, all of it stays in the window.
        let area = frame::content_size(window);
        let at = menu.at - frame::content_origin(window);
        let left = f32::from(at.x).min(f32::from(area.width) - width - 12.);
        let top = f32::from(at.y).min(f32::from(area.height) - height - 12.);
        let mut list = column()
            .id("context-menu")
            .absolute()
            .left(px(left.max(0.)))
            .top(px(top.max(0.)))
            .w(px(width))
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
                    .debug_selector(move || format!("context-{i}"))
                    .child(label.clone())
                    .on_click(cx.listener(move |this, _, _, cx| this.do_it(what.clone(), cx))),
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

    fn split_handle(&self, split: Split, cx: &mut Context<Self>) -> Stateful<Div> {
        let vertical = split == Split::Side;
        let handle = div()
            .id(("split", split as usize))
            .debug_selector(|| format!("{split:?}"))
            .absolute()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    if e.click_count == 2 {
                        this.layout.resize(split, Layout::default().wanted(split));
                        this.keep_layout();
                    }
                    this.drag = Some(Drag {
                        split,
                        from: e.position,
                        size: this.layout.wanted(split),
                    });
                    cx.notify();
                }),
            );
        let active = self.drag.as_ref().is_some_and(|d| d.split == split);
        let line = div().bg(rgb(if active { ACCENT } else { LINE }));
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

    /// The line of tabs of a group and the panel that is chosen in it.
    fn group(&self, group: Group, cx: &mut Context<Self>) -> Div {
        let Some(active) = self.layout.active(group) else {
            return column();
        };
        let tabs = self.layout.tabs(group).collect();
        self.framed(tabs, active, Some(group), cx)
    }

    fn framed(
        &self,
        tabs: Vec<Panel>,
        active: Panel,
        group: Option<Group>,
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
            strip = strip.child(self.tab(tab, tab == active, cx));
        }
        let hint = self.panel_hint(active, cx);
        let large = group.is_none();
        let maximize = small_tool(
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
        }));
        strip = strip
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .pl_3()
                    .pr_1()
                    .justify_end()
                    .overflow_hidden()
                    .child(hint),
            )
            .child(maximize)
            .children(group.map(|group| {
                small_tool(("fold", group as usize), "fold")
                    .tooltip(tip("Fold these panels away", ""))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.layout.toggle_group(group);
                        this.keep_layout();
                        cx.notify();
                    }))
            }));
        // What a machine prints and shows stands on the ground of code.
        let ground = match active {
            Panel::Console | Panel::Screen => BG,
            _ => PANEL,
        };
        column()
            .size_full()
            .bg(rgb(ground))
            .child(strip.bg(rgb(PANEL)))
            .child(self.panel_body(active, cx))
    }

    fn tab(&self, panel: Panel, on: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let group = self.layout.group_of(panel);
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
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.show_panel(panel);
                if event.click_count() == 2 {
                    this.maximize(panel);
                }
                this.keep_layout();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let others = Group::ALL.into_iter().filter(|other| *other != group);
                    let mut items: Vec<_> = others
                        .map(|to| {
                            (
                                format!("Move to {}", to.title()).into(),
                                Do::Move(panel, to),
                            )
                        })
                        .collect();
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

    /// Brings a panel into sight, with what it needs to have something to show.
    pub(super) fn show_panel(&mut self, panel: Panel) {
        self.layout.show(panel);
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
        if large && has_keyboard(&w.frame.state) && !w.is_past() {
            self.typing = Typing::Screen;
        } else if !large && self.typing == Typing::Screen {
            self.release_keys();
            self.typing = Typing::Commands;
        }
    }

    fn panel_body(&self, panel: Panel, cx: &mut Context<Self>) -> AnyElement {
        match panel {
            Panel::Console => self.console_panel(cx).into_any_element(),
            Panel::Memory => self.memory_panel(cx).into_any_element(),
            Panel::Screen => self.screen_panel(cx).into_any_element(),
            Panel::Registers | Panel::Float | Panel::Control => {
                self.registers_panel(panel, cx).into_any_element()
            }
            Panel::Value => self.value_panel(cx).into_any_element(),
            Panel::Calls => self.calls_panel(cx).into_any_element(),
            Panel::Stops => self.stops_panel(cx).into_any_element(),
        }
    }

    /// What a panel says beside its tabs.
    fn panel_hint(&self, panel: Panel, cx: &mut Context<Self>) -> Div {
        match panel {
            Panel::Console => self.console_hint(cx),
            Panel::Memory => self.memory_hint(),
            Panel::Screen => self.screen_hint(cx),
            _ => row(),
        }
    }

    pub(super) fn bench(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let time = match self.workspace.is_some() {
            true => self.timeline_height(),
            false => 0.,
        };
        let bars = toolbar::HEIGHT + toolbar::STATUS_HEIGHT + time;
        let area = frame::content_size(window);
        let (width, height) = (f32::from(area.width), f32::from(area.height) - bars);
        let Some(w) = &mut self.workspace else {
            return self.welcome(cx);
        };
        // A screen has a panel once something is drawn on it or somebody asks
        // for it: most programs for a machine with a screen never use it.
        let was_used = w.screen.is_used();
        let used = w.update_screen(window);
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
        if let Some(panel) = self.layout.maximized() {
            return div().flex().flex_1().min_h_0().child(self.framed(
                vec![panel],
                panel,
                None,
                cx,
            ));
        }
        let sizes = self.layout.sizes(width, height);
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
        let bench = div().flex().flex_1().min_h_0().child(left);
        if sizes.side == 0. {
            return bench;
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
        bench.child(side.child(self.split_handle(Split::Side, cx)))
    }
}

/// Follows the pointer wherever it is, not only over what lets it through.
pub(super) fn follow_drag(cx: &mut Context<Studio>) -> impl IntoElement + use<> {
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
                let end = |this: &mut Studio, cx: &mut Context<Studio>| {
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
