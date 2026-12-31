//! The program, with the next instruction in it.

use super::{widgets::*, *};
use lemu::Idle;
use lemu_studio::engine::listing::Row;

pub const ROW: f32 = 20.;
/// Width of the margin: a place for a breakpoint and one for the machine.
const MARGIN: f32 = 30.;
/// From this width on, rows also show the encoded instructions.
const SPACIOUS: f32 = 560.;

/// Scrolls so that a row is in sight with some context. Stepping scrolls line
/// by line; a jump puts the target in the upper third.
pub fn reveal(scroll: &UniformListScrollHandle, row: usize) {
    let (top, height) = {
        let list = scroll.0.borrow();
        let height = list.last_item_size.map_or(px(0.), |s| s.item.height);
        (-list.base_handle.offset().y, height)
    };
    let top = f32::from(top) / ROW;
    let rows = f32::from(height) / ROW;
    let (margin, at) = (3., row as f32);
    let place = |at: f32| scroll.scroll_to_item_strict(at.max(0.) as usize, ScrollStrategy::Top);
    if at < top - 4. || at > top + rows + 4. {
        place((at - rows / 3.).floor());
    } else if at < top + margin {
        place(at - margin);
    } else if at + 1. > top + rows - margin {
        place((at + 1. + margin - rows).ceil());
    } else {
        // A request that still waits for the next picture leads elsewhere.
        scroll.0.borrow_mut().deferred_scroll_to_item = None;
    }
}

/// The line of code or the value that was selected last, as text.
pub fn selected_text<C: Shown>(w: &View<C>) -> Option<String> {
    let line = || {
        let addr = w.cursor?;
        let line = w.line_at(addr)?;
        let raw = format!("{:0w$x}", line.raw, w = usize::from(line.len) * 2);
        Some(format!("{}: {raw}  {}", w.address(addr), line.asm))
    };
    let value = || {
        let location = w.selection?;
        Some(w.digits(location, w.value(location)?))
    };
    match w.line_is_newer {
        true => line().or_else(value),
        false => value().or_else(line),
    }
}

impl<C: Shown> Studio<C> {
    pub(super) fn code_panel(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let Some(w) = &self.workspace.as_ref().map(Workspace::view) else {
            return column();
        };
        let encoded = width >= SPACIOUS;
        let count = w.listing.rows().len();
        let list = uniform_list(
            "code",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let Some(w) = &this.workspace.as_ref().map(Workspace::view) else {
                    return vec![];
                };
                // Where the next instruction leads if it jumps.
                let next = w.is_readable().then(|| w.line_at(w.on_hart().pc()));
                let target = next.flatten().and_then(|line| line.asm.target);
                let rows = w.listing.rows().get(range).unwrap_or_default();
                let others = others(w);
                rows.iter()
                    .map(|&row| this.code_row(w, row, encoded, (target, &others), cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&w.code_scroll)
        .flex_1();
        // At full speed the list does not follow, and the name would stand
        // over other code.
        let function = w.is_readable().then(|| w.function_at(w.on_hart().pc()));
        let function = function.flatten();
        let scroll = w.code_scroll.0.borrow().base_handle.clone();
        column()
            .flex_1()
            .bg(rgb(BG))
            .child(
                // As high as the tabs beside it.
                header("Code")
                    .h(px(workbench::TABS))
                    .children(self.harts(w, cx))
                    .children(function.map(|f| mono(f.name.clone(), FAINT).truncate())),
            )
            .child(column().relative().flex_1().child(list).child(scrollbar(
                "code",
                scroll,
                self.grip.clone(),
            )))
    }

    /// A button for each hart, if there are several.
    fn harts(&self, w: &View<C>, cx: &mut Context<Self>) -> Option<Div> {
        let state = w.state();
        let mut buttons = row().flex_shrink_0().gap(px(2.));
        for hart in 0..state.harts() {
            // At full speed the turns would only flicker.
            let stands = w.is_readable();
            let next = stands && state.hart() == hart;
            let idle = state.idle_of(hart).filter(|_| stands);
            let asleep = idle.is_some();
            let does = match (next, idle) {
                (_, Some(Idle::Interrupt)) => ", asleep",
                (_, Some(Idle::Event)) => ", waits for an event",
                (_, Some(Idle::Off)) => ", off",
                (true, None) => ", makes the next step",
                (false, None) => "",
            };
            let place = place_of(w, hart).map_or(String::new(), |name| format!(" in {name}"));
            let hint = tip(
                format!("Hart {hart}{place}{does}"),
                actions::shortcut(Action::NextHart),
            );
            buttons = buttons.child(
                choice(("hart", usize::from(hart)), hart, hart == w.hart())
                    .debug_selector(move || format!("hart-{hart}"))
                    .relative()
                    .when(asleep, |s| s.text_color(rgb(FAINT)))
                    .when(next, |s| {
                        let line = div().absolute().bottom_0().left_1().right_1().h(px(2.));
                        s.child(line.rounded_full().bg(rgb(ACCENT)))
                    })
                    .tooltip(hint)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(w) = &mut this.workspace {
                            w.look_at_hart(hart);
                        }
                        cx.notify();
                    })),
            );
        }
        w.has_harts().then_some(buttons)
    }

    fn code_row(
        &self,
        w: &View<C>,
        row: Row,
        encoded: bool,
        (target, others): (Option<u64>, &[(u64, u8)]),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let addr = row.addr;
        if !row.is_instruction {
            let function = w.function_at(addr);
            return widgets::row()
                .h(px(ROW))
                .pl(px(MARGIN))
                .child(
                    mono(function.map_or(String::new(), |f| f.name.clone()), TEXT)
                        .font_weight(FontWeight::MEDIUM),
                )
                .into_any_element();
        }
        let Some(line) = w.line_at(addr) else {
            return div().h(px(ROW)).into_any_element();
        };
        let next = w.is_readable() && w.on_hart().pc() == addr;
        let past = w.is_past();
        let faulted =
            next && !past && w.is_next() && matches!(w.frame.status, Status::Fault { .. });
        let selected = w.cursor == Some(addr);
        let marked = next || selected;
        let stops = w.frame.stops.stops_at(addr, w.on_hart(), &w.symbols);
        // The colour of the past is the same everywhere.
        let (tone, ground) = match (faulted, past) {
            (true, _) => (ERROR, ERROR_BG),
            (_, true) => (CHANGED, CHANGED_BG),
            _ => (ACCENT, ACCENT_BG),
        };

        // The margin sets breakpoints, as in every debugger. Beside the place
        // for one is the place of the machine, so that a line can have both.
        let slot = || div().w(px(12.)).flex().justify_center();
        let stop = div().size(px(8.)).rounded_full().map(|dot| match stops {
            true => dot.bg(rgb(ERROR)),
            false => dot.group_hover("margin", |s| s.bg(shade(ERROR, 0x60))),
        });
        let mut here = others
            .iter()
            .filter(|(pc, _)| *pc == addr)
            .map(|(_, hart)| hart);
        let other = here.next().map(|hart| match here.next() {
            Some(_) => format!("{hart}+"),
            None => hart.to_string(),
        });
        let mark = slot().text_size(px(9.)).map(|mark| {
            match (next, other, target == Some(addr)) {
                (true, ..) => mark.text_color(rgb(tone)).child("▶"),
                (false, Some(other), _) => mark
                    .text_color(rgb(ACCENT))
                    .child(other.clone())
                    .debug_selector(move || format!("at-{other}")),
                // Where the next instruction goes if it jumps.
                (false, None, true) => mark.text_color(rgb(MUTED)).child("▷"),
                (false, None, false) => mark,
            }
        });
        let margin = widgets::row()
            .id(("margin", addr))
            .group("margin")
            .w(px(MARGIN))
            .h_full()
            .flex_shrink_0()
            .pl(px(4.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if let Some(w) = &mut this.workspace {
                    w.toggle_breakpoint(addr);
                }
                cx.notify();
            }))
            .child(slot().child(stop))
            .child(mark);
        let leads = line.asm.target;
        widgets::row()
            .id(("code", addr))
            .h(px(ROW))
            .w_full()
            .pr_3()
            .font_family(MONO)
            .text_size(px(12.))
            .cursor_pointer()
            // The pointer does not hide where the machine and the cursor are.
            .when(!marked, |s| s.hover(|s| s.bg(rgb(HOVER))))
            .when(selected, |s| s.bg(rgb(SELECTED)))
            .when(next, |s| s.bg(rgb(ground)))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.typing = Typing::Commands;
                if let Some(w) = &mut this.workspace {
                    w.cursor = Some(addr);
                    w.line_is_newer = true;
                    if event.click_count() == 2 {
                        this.act(Action::RunToCursor, cx);
                    }
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.typing = Typing::Commands;
                    let Some(w) = &mut this.workspace else { return };
                    // What the menu offers is about this line.
                    w.cursor = Some(addr);
                    w.line_is_newer = true;
                    let address = format!("0x{}", w.address(addr));
                    let label = leads.map(|to| (w.view().label(to), to));
                    use Action::*;
                    let offered = [
                        (Breakpoint, "Toggle a breakpoint"),
                        (RunToCursor, "Run to this line"),
                        (SetPc, "Continue from this line"),
                        (Copy, "Copy this line"),
                    ];
                    let offered = offered.into_iter().filter(|(action, _)| this.can(*action));
                    let mut items: Vec<_> = offered
                        .map(|(action, title)| (title.into(), Do::Act(action)))
                        .collect();
                    items.push(("Copy its address".into(), Do::Copy(address.into())));
                    if let Some((label, to)) = label {
                        items.push((format!("Show {label}").into(), Do::Code(to)));
                    }
                    this.open_menu(event.position, items, cx);
                }),
            )
            .child(margin)
            .child(
                text(w.address(addr), if next { TEXT } else { FAINT })
                    .flex_shrink_0()
                    .mr_4(),
            )
            .when(encoded, |s| {
                let raw = format!("{:0w$x}", line.raw, w = usize::from(line.len) * 2);
                // A marked row is lighter than the faintest text allows.
                let color = if marked { FAINT } else { GHOST };
                s.child(text(raw, color).w(px(76.)).flex_shrink_0())
            })
            .child(
                text(line.asm.mnemonic, MNEMONIC)
                    .min_w(px(66.))
                    .pr_2()
                    .flex_shrink_0()
                    .whitespace_nowrap(),
            )
            .child(text(line.asm.operands, TEXT).flex_1().min_w_0().truncate())
            .children(next.then(|| self.effect(w)).flatten())
            .into_any_element()
    }

    /// What the next instruction did when it was executed, known in the past.
    fn effect(&self, w: &View<C>) -> Option<Div> {
        let step = w.moment()?.next.as_ref().filter(|_| w.is_next())?;
        let label = describe(w, step)?;
        Some(
            text(label, CHANGED)
                .max_w(px(260.))
                .flex_shrink_0()
                .pl_3()
                .truncate(),
        )
    }
}

/// The function that a hart is in, while the machine is slow enough to tell.
pub fn place_of<'a, C: Shown>(w: &'a View<C>, hart: u8) -> Option<&'a str> {
    let on = w.is_readable().then(|| OnHart::new(w.state(), hart))?;
    let function = on.scope(&w.symbols).function_at(on.pc())?;
    Some(&function.name)
}

/// Where the harts stand that are not looked at, as far as that is in the same code:
/// processes have other code at the same addresses.
fn others<C: Shown>(w: &View<C>) -> Vec<(u64, u8)> {
    if !w.is_readable() {
        return vec![];
    }
    let harts = (0..w.state().harts()).filter(|&hart| hart != w.hart());
    let harts = harts.map(|hart| OnHart::new(w.state(), hart));
    let same = |on: &OnHart<C>| on.translate(on.pc()) == w.on_hart().translate(on.pc());
    harts.filter(same).map(|on| (on.pc(), on.hart())).collect()
}

/// The most telling thing that a step did.
pub fn describe<C: Shown>(w: &View<C>, step: &Step) -> Option<String> {
    if let Some(trap) = step.trap {
        let kind = if trap.interrupt {
            "interrupt"
        } else {
            "exception"
        };
        return Some(format!("{kind} {}", trap.cause));
    }
    if let Some(access) = step.accesses.last() {
        // The program knows only the address that it used.
        let (place, value) = (w.label(access.virt), w.readable(access.value));
        return Some(match access.kind {
            AccessKind::Store | AccessKind::DeviceStore => format!("{place} = {value}"),
            AccessKind::Load | AccessKind::DeviceLoad => format!("reads {value} from {place}"),
            // These two know nothing about the addresses of the program.
            AccessKind::Transfer => {
                format!("a device writes {} = {value}", w.label(access.addr))
            }
            AccessKind::PageTable => format!("marks {} = {value}", w.label(access.addr)),
            AccessKind::Input => format!("reads {value} from outside"),
            AccessKind::Output => format!("prints {:?}", char::from(access.value as u8)),
        });
    }
    let (register, value) = step.registers.first()?;
    let register = Location::Register {
        hart: step.hart,
        index: *register,
    };
    let value = w.shown(register, *value);
    Some(format!("{} = {value}", w.name(register)))
}
