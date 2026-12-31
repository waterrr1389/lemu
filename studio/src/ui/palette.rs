//! Every command, symbol and address, found by typing a part of it.

use super::{widgets::*, *};
use lemu::Symbol;

const SHOWN: usize = 12;

pub struct Palette {
    input: TextInput,
    choice: usize,
    /// Whether commands are among the results, or only places.
    commands: bool,
}

struct Found {
    label: String,
    detail: String,
    go: Go,
    /// Why this cannot be done now, if it cannot.
    refused: Option<&'static str>,
}

#[derive(Clone, Copy)]
enum Go {
    Act(Action),
    Code(u64),
    Memory(u64, u8),
    /// Toggles a breakpoint in one of the programs that a system runs.
    Stop(usize, u64),
    Dive,
}

/// How well `text` matches: words in the order typed, earlier is better.
fn score(text: &str, query: &str) -> Option<usize> {
    let text = text.to_lowercase();
    let mut from = 0;
    let mut first = None;
    for word in query.split_whitespace() {
        let at = from + text[from..].find(word)?;
        first.get_or_insert(at);
        from = at + word.len();
    }
    Some(first.unwrap_or(0))
}

impl<C: Shown> Studio<C> {
    pub(super) fn open_palette(&mut self, commands: bool, cx: &mut Context<Self>) {
        self.palette = Some(Palette {
            input: TextInput::default(),
            choice: 0,
            commands,
        });
        cx.notify();
    }

    fn found(&self, palette: &Palette) -> Vec<Found> {
        let query = palette.input.text().trim().to_lowercase();
        let mut found = vec![];
        if palette.commands {
            for entry in actions::ENTRIES {
                let Some(at) = score(entry.title, &query) else {
                    continue;
                };
                if entry.action == Action::Palette {
                    continue;
                }
                // What cannot be done now is found as well, if there is a
                // reason to give: who looks for it learns what it needs.
                let refused = match self.can(entry.action) {
                    true => None,
                    false => match self.why_not(entry.action) {
                        Some(why) => Some(why),
                        None => continue,
                    },
                };
                let command = Found {
                    label: entry.title.into(),
                    detail: actions::shortcut(entry.action),
                    go: Go::Act(entry.action),
                    refused,
                };
                found.push((at, command));
            }
        }
        if let Some(w) = &self.workspace.as_ref().map(Workspace::view)
            && !(palette.commands && query.is_empty())
        {
            let symbols = &w.symbols;
            let hex = query.strip_prefix("0x").unwrap_or(&query);
            if let Ok(addr) = u64::from_str_radix(hex, 16)
                && let place = w.on_hart().translate(addr).unwrap_or(addr)
                && w.state().read(place, &mut [0])
            {
                let detail = w.scope.label(addr).unwrap_or_default();
                let in_memory = match place == addr {
                    true => detail.clone(),
                    false => format!("really at 0x{}", w.address(place)),
                };
                let shown = w.address(addr);
                found.push((
                    0,
                    Found {
                        label: format!("Memory at 0x{shown}"),
                        detail: in_memory,
                        go: Go::Memory(place & !3, 4),
                        refused: None,
                    },
                ));
                found.push((
                    0,
                    Found {
                        label: format!("Code at 0x{shown}"),
                        detail,
                        go: Go::Code(addr),
                        refused: None,
                    },
                ));
            }
            // Commands come first where both match equally well.
            for function in symbols.functions() {
                if let Some(at) = score(&function.name, &query) {
                    found.push((
                        at + 1,
                        Found {
                            label: function.name.clone(),
                            detail: "function".into(),
                            go: Go::Code(function.addr),
                            refused: None,
                        },
                    ));
                }
            }
            let object = |object: &Symbol, program: Option<&str>| {
                let at = score(&object.name, &query)?;
                let size = match object.size {
                    8.. => u8::min(8, w.isa.word),
                    4.. => 4,
                    2.. => 2,
                    _ => 1,
                };
                // Memory is shown where it is, not where the program sees it.
                let place = w.on_hart().translate(object.addr).unwrap_or(object.addr);
                let bytes = format!("{} bytes", object.size);
                let found = Found {
                    label: object.name.clone(),
                    detail: match program {
                        Some(program) => format!("{bytes} in {program}"),
                        None => bytes,
                    },
                    go: Go::Memory(place, size),
                    refused: None,
                };
                Some((at + 1, found))
            };
            found.extend(symbols.objects().filter_map(|o| object(o, None)));
            for (index, program) in symbols.programs().iter().enumerate() {
                let name = program.name();
                let here = program.is_in(w.state(), w.on_hart().hart());
                for function in program.symbols().functions() {
                    let Some(at) = score(&function.name, &query) else {
                        continue;
                    };
                    let (detail, go) = match here {
                        true => (format!("function in {name}"), Go::Code(function.addr)),
                        false => (
                            format!("breakpoint in {name}, which does not run here now"),
                            Go::Stop(index, function.addr),
                        ),
                    };
                    let (label, refused) = (function.name.clone(), None);
                    let found_here = Found {
                        label,
                        detail,
                        go,
                        refused,
                    };
                    found.push((at + 1, found_here));
                }
                if here {
                    let objects = program.symbols().objects();
                    found.extend(objects.filter_map(|o| object(o, Some(name))));
                }
            }
        }
        // Not in the table of commands, where everybody would read of it.
        if palette.commands && query == "lemu" {
            let label = match theme::is_deep() {
                true => "Return to the surface",
                false => "Dive to LeMU",
            };
            let (label, detail) = (label.into(), "51 m".into());
            let (go, refused) = (Go::Dive, None);
            let dive = Found {
                label,
                detail,
                go,
                refused,
            };
            found.push((0, dive));
        }
        // Without a query the table's own order is the best one.
        if query.is_empty() {
            return found.into_iter().map(|(_, found)| found).collect();
        }
        found.sort_by_key(|(at, found)| (*at, found.label.len()));
        // What cannot be done now comes later, but not behind all the symbols
        // of a large program, where nobody would find it. What can be done has
        // at least half of the rows that are shown.
        let found = found.into_iter().map(|(_, found)| found);
        let (refused, mut found): (Vec<_>, Vec<_>) =
            found.partition(|found| found.refused.is_some());
        let room = SHOWN.saturating_sub(refused.len()).max(SHOWN / 2);
        let at = found.len().min(room);
        found.splice(at..at, refused);
        found
    }

    pub(super) fn palette_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(mut palette) = self.palette.take() else {
            return;
        };
        cx.notify();
        let found = self.found(&palette);
        match event.keystroke.key.as_str() {
            "escape" => return,
            "enter" => {
                if let Some(found) = found.get(palette.choice) {
                    return self.go(found.go, cx);
                }
            }
            "down" => palette.choice = (palette.choice + 1).min(found.len().saturating_sub(1)),
            "up" => palette.choice = palette.choice.saturating_sub(1),
            _ => {
                palette.input.key(event, cx);
                palette.choice = 0;
            }
        }
        self.palette = Some(palette);
    }

    fn go(&mut self, go: Go, cx: &mut Context<Self>) {
        self.palette = None;
        match go {
            Go::Act(action) => self.act(action, cx),
            Go::Memory(addr, size) => self.select(Location::Memory { addr, size }, cx),
            Go::Code(addr) => self.show_code(addr, cx),
            Go::Dive => theme::dive(),
            Go::Stop(index, addr) => {
                if let Some(w) = &mut self.workspace
                    && let Some(program) = w.symbols.programs().get(index).cloned()
                {
                    w.change_stops(|stops| stops.toggle(addr, Some(program.name())));
                }
            }
        }
        cx.notify();
    }

    pub(super) fn palette_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<C>> {
        let palette = self.palette.as_ref()?;
        let found = self.found(palette);
        // The choice stays in sight in a list longer than the room for it.
        // As many rows as fit below the line that is typed, and above the
        // one that says what the chosen command waits for.
        let height = f32::from(frame::content_size(window).height);
        let refused = found.get(palette.choice).and_then(|found| found.refused);
        let taken = if refused.is_some() { 134. } else { 100. };
        let shown = (((height - taken) / 26.) as usize).clamp(1, SHOWN);
        let first = (palette.choice + 1).saturating_sub(shown);
        let mut list = column().pt_1();
        for (i, found) in found.iter().enumerate().skip(first).take(shown) {
            let go = found.go;
            let is_action = matches!(go, Go::Act(_));
            let tone = if found.refused.is_some() { FAINT } else { TEXT };
            let label = if is_action {
                text(found.label.clone(), tone)
            } else {
                mono(found.label.clone(), tone)
            };
            list = list.child(
                row()
                    .id(("found", i))
                    .debug_selector(move || format!("found-{i}"))
                    .h(px(26.))
                    .px_2()
                    .gap_3()
                    .rounded_md()
                    .cursor_pointer()
                    .when(i == palette.choice, |s| s.bg(rgb(ACCENT_BG)))
                    .hover(|s| s.bg(rgb(ACCENT_BG)))
                    .on_click(cx.listener(move |this, _, _, cx| this.go(go, cx)))
                    // The pointer chooses nothing, and is told here.
                    .when_some(found.refused, |s, why| s.tooltip(tip(why, "")))
                    .child(label.truncate())
                    .child(div().flex_1())
                    .child(text(found.detail.clone(), FAINT).flex_shrink_0()),
            );
        }
        if found.is_empty() {
            list = list.child(text("Nothing matches", FAINT).px_2().py_1());
        }
        if let Some(why) = refused {
            list = list.child(
                text(why, CHANGED)
                    .debug_selector(|| "refused".into())
                    .mt_1()
                    .px_2()
                    .pt(px(6.))
                    .pb_1()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .text_size(px(11.5)),
            );
        }
        let placeholder = if palette.commands {
            "Command, symbol or 0x address"
        } else {
            "Symbol or 0x address"
        };
        Some(
            div()
                .id("palette-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(48.))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.palette = None;
                    cx.notify();
                }))
                .child(
                    column()
                        .id("palette")
                        .w(px(460.))
                        // The window of a panel may be narrower.
                        .max_w_full()
                        .p_2()
                        .rounded_lg()
                        .bg(rgb(PANEL))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .shadow_lg()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(field(&palette.input, placeholder, true))
                        .child(list),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::score;

    #[test]
    fn words_match_in_order() {
        assert_eq!(score("Step over a call", "over"), Some(5));
        assert_eq!(score("Step over a call", "st call"), Some(0));
        assert_eq!(score("Step over a call", "call step"), None);
        assert_eq!(score("Quit", ""), Some(0));
    }
}
