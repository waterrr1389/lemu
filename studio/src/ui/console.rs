//! What the machine printed, and what is typed to it.

use super::{widgets::*, *};
use lemu::riscv::Device;
use lemu_studio::engine::{
    console::{Console, lines},
    session::Command,
};

const ROW: f32 = 18.;
/// Width of a character of the console's font.
const CHARACTER: f32 = 7.2;
/// Text that can be scrolled back to.
const SHOWN: usize = 128 << 10;
/// Unread characters that are shown.
const UNREAD: usize = 4 << 10;

#[derive(Default)]
pub struct ConsoleView {
    lines: Rc<Vec<SharedString>>,
    /// The same text before it was broken into lines.
    text: SharedString,
    /// What was typed and not read yet, continuing the last line.
    unread: Rc<Vec<SharedString>>,
    typed: Vec<u8>,
    printed: u64,
    /// Characters that fit in a line, measured while painting.
    columns: Rc<Cell<usize>>,
    /// The width the lines were broken for.
    broken: usize,
    /// Why what was typed is not a number.
    problem: Option<String>,
    scroll: UniformListScrollHandle,
}

impl ConsoleView {
    #[cfg(test)]
    pub fn unread(&self) -> &[SharedString] {
        &self.unread
    }

    /// Unread text begins in the last line that was printed.
    fn rows(&self) -> usize {
        let printed = self.lines.len();
        match self.unread.len() {
            0 => printed,
            more => printed.max(1) + more - 1,
        }
    }

    /// Takes over new text, and stays at the end if the end was shown.
    pub fn follow(&mut self, console: &Console, state: &Machine) {
        let columns = match self.columns.get() {
            // Not painted yet. The lines are broken again once it is.
            0 => 80,
            columns => columns,
        };
        let typed = unread(state);
        let known = (self.printed, self.broken, &self.typed);
        if known == (console.printed(), columns, &typed) {
            return;
        }
        self.broken = columns;
        let at_end = {
            let list = self.scroll.0.borrow();
            let hidden = list.base_handle.max_offset().y + list.base_handle.offset().y;
            hidden <= px(ROW)
        };
        self.printed = console.printed();
        let text = console.tail(SHOWN);
        let lines = match text.is_empty() {
            true => vec![],
            false => lines(&text, columns),
        };
        let used = lines.last().map_or(0, |line| line.chars().count());
        self.unread = Rc::new(broken(&typed, used, columns));
        self.typed = typed;
        self.lines = Rc::new(lines.into_iter().map(Into::into).collect());
        self.text = text.into();
        if at_end && self.rows() > 0 {
            self.scroll
                .scroll_to_item(self.rows() - 1, ScrollStrategy::Bottom);
        }
    }
}

/// Characters that wait in the machine until the program reads them.
fn unread(state: &Machine) -> Vec<u8> {
    let uarts = state.devices().filter_map(|(_, device)| match device {
        Device::Uart(uart) => Some(&uart.received),
        _ => None,
    });
    uarts.flatten().copied().take(UNREAD).collect()
}

/// Shows typed characters, those that move or act included, in lines of which
/// the first has `used` columns already.
fn broken(typed: &[u8], used: usize, columns: usize) -> Vec<SharedString> {
    let text: Vec<char> = String::from_utf8_lossy(typed)
        .chars()
        .flat_map(|c| match c {
            '\r' | '\n' => vec!['↵'],
            '\x7f' => vec!['^', '?'],
            c if c.is_ascii_control() => vec!['^', char::from(c as u8 ^ 0x40)],
            c => vec![c],
        })
        .collect();
    if text.is_empty() {
        return vec![];
    }
    let columns = columns.max(1);
    let (first, rest) = text.split_at(text.len().min(columns.saturating_sub(used)));
    let rest = rest.chunks(columns);
    std::iter::once(first)
        .chain(rest)
        .map(|line| line.iter().collect::<String>().into())
        .collect()
}

impl ConsoleView {
    /// What was printed, as far as it is kept, without colours and in the
    /// lines that the program made.
    pub fn printed_text(&self) -> SharedString {
        lines(&self.text, usize::MAX).join("\n").into()
    }

    /// How far the lines are scrolled, if there are any. Without lines the
    /// list is not drawn, and what it knew of its length is out of date.
    pub fn scrolled(&self) -> Option<ScrollHandle> {
        (self.rows() > 0).then(|| self.scroll.0.borrow().base_handle.clone())
    }
}

impl Studio {
    /// Where the keyboard goes, or how to give it to the console, the most
    /// important first.
    pub(super) fn console_hint(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(w) = &self.workspace else {
            return vec![];
        };
        let typing = self.typing == Typing::Console;
        let asks = w.waits_for_number() && !w.is_past();
        let keyed = |key: String, words: &'static str| {
            row().gap_2().child(key_hint(key)).child(text(words, FAINT))
        };
        match (typing, w.takes_text()) {
            (_, true) if w.is_past() => self.past_choices(Typing::Console, cx),
            (true, _) => vec![
                keyed(actions::pretty("shift-escape"), "to stop"),
                text(
                    if asks {
                        "Type a number"
                    } else {
                        "Typing goes to the machine"
                    },
                    ACCENT,
                ),
            ],
            (false, true) => vec![keyed(actions::shortcut(Action::TypeToConsole), "to type")],
            (false, false) => vec![],
        }
    }

    pub(super) fn console_panel(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let panel = column()
            .id("console")
            .debug_selector(|| "console".into())
            .flex_1()
            .min_h_0()
            .pt_1();
        let Some(w) = &self.workspace else {
            return panel;
        };
        let typing = self.typing == Typing::Console;
        let asks = w.waits_for_number() && !w.is_past();
        let past = w.is_past();
        let all = w.console.lines.clone();
        let unread = w.console.unread.clone();
        let rows = w.console.rows();
        // Where unread text begins.
        let end = all.len().saturating_sub(1);
        let caret = typing && !asks && !past;
        let list = uniform_list(
            "console-lines",
            rows,
            move |range: std::ops::Range<usize>, _, _| {
                range
                    .map(|i| {
                        row()
                            .h(px(ROW))
                            .px_3()
                            .children(
                                all.get(i)
                                    .map(|line| mono(line.clone(), TEXT).whitespace_nowrap()),
                            )
                            .children(
                                i.checked_sub(end)
                                    .and_then(|i| unread.get(i))
                                    .map(|line| mono(line.clone(), FAINT).whitespace_nowrap()),
                            )
                            .when(caret && i + 1 == rows, |s| s.child(self::caret()))
                    })
                    .collect::<Vec<_>>()
            },
        )
        .track_scroll(&w.console.scroll)
        .flex_1();
        let empty = rows == 0;
        let nothing = match w.console.printed {
            0 => "Nothing printed yet",
            _ => "What was printed by then is no longer kept",
        };
        let columns = w.console.columns.clone();
        let studio = cx.weak_entity();
        let measure = canvas(
            move |area, _, cx| {
                let now = ((f32::from(area.size.width) - 24.) / CHARACTER).max(1.) as usize;
                if columns.replace(now) != now {
                    cx.defer(move |cx| {
                        studio.update(cx, |this, cx| this.break_lines(cx)).ok();
                    });
                }
            },
            |_, _, _, _| {},
        );
        panel
            .relative()
            .child(measure.absolute().size_full())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    let Some(w) = &this.workspace else { return };
                    let text = w.console.printed_text();
                    let mut items = vec![];
                    if !text.is_empty() {
                        items.push(("Copy what was printed".into(), Do::Copy(text)));
                    }
                    if this.can(Action::TypeToConsole) {
                        let title = actions::entry(Action::TypeToConsole).title;
                        items.push((title.into(), Do::Act(Action::TypeToConsole)));
                    }
                    this.open_menu(event.position, items, cx);
                }),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let takes = |w: &Workspace| w.takes_text();
                let past = this.workspace.as_ref().is_some_and(Workspace::is_past);
                let takes = this.workspace.as_ref().is_some_and(takes);
                if takes && past || this.can(Action::TypeToConsole) {
                    this.typing = Typing::Console;
                    cx.notify();
                }
            }))
            .when(!empty, |s| s.child(list))
            .when(empty, |s| {
                s.child(
                    row()
                        .px_3()
                        .flex_1()
                        .items_start()
                        .when(!asks, |s| s.child(text(nothing, FAINT)))
                        .when(caret, |s| s.child(self::caret())),
                )
            })
            .when(asks, |s| {
                s.child(
                    row()
                        .flex_shrink_0()
                        .px_3()
                        .pb_2()
                        .gap_2()
                        .child(text("The program waits for a number", CHANGED))
                        .child(field(&w.answer, "42, -1 or 0x2a", typing).w(px(220.)))
                        .children(w.console.problem.clone().map(|m| text(m, CHANGED))),
                )
            })
    }

    fn break_lines(&mut self, cx: &mut Context<Self>) {
        if let Some(w) = &mut self.workspace {
            w.follow_console();
            cx.notify();
        }
    }

    pub(super) fn console_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(w) = &mut self.workspace else { return };
        let keystroke = &event.keystroke;
        cx.notify();
        if w.waits_for_number() {
            if keystroke.key != "enter" {
                w.console.problem = None;
                return w.answer.key(event, cx);
            }
            // Every machine word is an answer; the read decides how much of it
            // it takes.
            match parse_value(w.answer.text(), 8 * u32::from(w.isa.word)) {
                Ok(value) => {
                    w.answer = TextInput::default();
                    w.send(Command::Send(lemu::riscv::Input::Answer(value)));
                }
                Err(problem) => w.console.problem = Some(problem),
            }
            return;
        }
        let control = keystroke.modifiers.control;
        let paste = keystroke.key == "v"
            && (control && keystroke.modifiers.shift || keystroke.modifiers.platform);
        let bytes = if paste {
            let item = cx.read_from_clipboard();
            item.and_then(|item| item.text())
                .unwrap_or_default()
                .into_bytes()
        } else {
            terminal_bytes(&keystroke.key, keystroke.key_char.as_deref(), control)
        };
        for byte in bytes {
            w.send(Command::Send(lemu::riscv::Input::Serial(byte)));
        }
    }
}

fn caret() -> Div {
    div().w(px(7.)).h(px(14.)).bg(rgb(ACCENT))
}
