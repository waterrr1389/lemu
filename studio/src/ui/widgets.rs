//! Small building blocks with the same look everywhere.

use super::{
    text_input::TextInput,
    theme::{rgb, *},
};
use gpui::{prelude::*, *};

pub fn row() -> Div {
    div().flex().items_center()
}

pub fn column() -> Div {
    div().flex().flex_col().min_h_0()
}

pub fn text(content: impl Into<SharedString>, color: Tone) -> Div {
    div().text_color(rgb(color)).child(content.into())
}

pub fn mono(content: impl Into<SharedString>, color: Tone) -> Div {
    text(content, color).font_family(MONO).text_size(px(12.))
}

/// Title line of a panel.
pub fn header(title: impl Into<SharedString>) -> Div {
    row()
        .h(px(30.))
        .flex_shrink_0()
        .px_3()
        .gap_2()
        .child(text(title, MUTED).font_weight(FontWeight::MEDIUM))
}

pub fn icon(name: &'static str, color: Tone) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(16.))
        .flex_shrink_0()
        .text_color(rgb(color))
}

/// A label that leads to another place in time.
pub fn link(id: impl Into<ElementId>, content: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .rounded_sm()
        .text_color(rgb(ACCENT))
        .hover(|s| s.bg(rgb(ACCENT_BG)).text_color(rgb(TEXT)))
        .child(content.into())
}

/// The heading of a part of a panel, set off from what is above.
pub fn section(title: &'static str) -> Div {
    column()
        .mt_1()
        .border_t_1()
        .border_color(rgb(LINE))
        .child(header(title))
}

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(24.))
        .px_2()
        .rounded_md()
        .cursor_pointer()
        .bg(rgb(RAISED))
        .hover(|s| s.bg(rgb(RAISED_HOVER)))
        .active(|s| s.bg(rgb(PRESSED)))
        .child(label.into())
}

/// An icon button; `enabled` false keeps its place but not its behaviour.
pub fn tool(id: &'static str, name: &'static str, enabled: bool) -> Stateful<Div> {
    row()
        .id(id)
        .size(px(26.))
        .justify_center()
        .rounded_md()
        // The toolbar around it moves the window.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when(enabled, |s| {
            // Lighter than a raised button at rest, which the one that runs is.
            s.cursor_pointer()
                .hover(|s| s.bg(rgb(RAISED_HOVER)))
                .active(|s| s.bg(rgb(PRESSED)))
        })
        .child(icon(name, if enabled { MUTED } else { DISABLED }))
}

/// A small icon button for the line of tabs of a panel.
pub fn small_tool(id: impl Into<ElementId>, name: &'static str) -> Stateful<Div> {
    row()
        .id(id)
        .size(px(22.))
        .flex_shrink_0()
        .justify_center()
        .rounded_md()
        .cursor_pointer()
        .hover(|s| s.bg(rgb(RAISED_HOVER)))
        .active(|s| s.bg(rgb(PRESSED)))
        .child(icon(name, MUTED).size(px(14.)))
}

/// Holds what opens from a button: against the button, below or above it,
/// with the left or the right edges in line, and all of it in the window.
/// The button is `relative`.
pub fn popover(content: impl IntoElement, below: bool, right: bool) -> Div {
    let anchor = match (below, right) {
        (true, false) => Anchor::TopLeft,
        (true, true) => Anchor::TopRight,
        (false, false) => Anchor::BottomLeft,
        (false, true) => Anchor::BottomRight,
    };
    let place = div().absolute();
    let place = match below {
        true => place.top_full().mt_1(),
        false => place.bottom_full().mb_1(),
    };
    let place = match right {
        true => place.right_0(),
        false => place.left_0(),
    };
    // Drawn after everything else, so nothing around the button cuts it off.
    let content = anchored()
        .anchor(anchor)
        .snap_to_window_with_margin(px(8.))
        .child(content);
    place.child(deferred(content).with_priority(1))
}

/// A row of a menu. `on` marks the choice that holds.
pub fn menu_row(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(26.))
        .px_2()
        .gap_2()
        .rounded_md()
        .cursor_pointer()
        .when(on, |s| s.bg(rgb(ACCENT_BG)))
        .hover(|s| s.bg(rgb(RAISED)))
}

pub fn key_hint(key: impl Into<SharedString>) -> Div {
    div()
        .px(px(5.))
        .h(px(17.))
        .rounded_sm()
        .bg(rgb(RAISED))
        .text_size(px(11.))
        .line_height(px(17.))
        .text_color(rgb(MUTED))
        .child(key.into())
}

/// A line being typed. The caret is there while the keyboard goes to it.
pub fn field(input: &TextInput, placeholder: &'static str, active: bool) -> Div {
    let empty = input.text().is_empty();
    row()
        .h(px(28.))
        .px_2()
        .rounded_md()
        .bg(rgb(BG))
        .border_1()
        .border_color(rgb(if active { ACCENT } else { BORDER }))
        .font_family(MONO)
        .text_size(px(12.))
        .child(
            div()
                .when(input.is_selected(), |s| s.bg(rgb(MARKED)))
                .child(input.text().to_owned()),
        )
        .when(active, |s| {
            s.child(div().w(px(1.)).h(px(15.)).bg(rgb(TEXT)))
        })
        .when(empty, |s| s.child(text(placeholder, FAINT).pl_1()))
}

struct Tooltip {
    label: SharedString,
    key: SharedString,
}

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(RAISED))
            .border_1()
            .border_color(rgb(BORDER))
            .shadow_md()
            .font_family(SANS)
            .text_size(px(12.))
            .text_color(rgb(TEXT))
            .child(self.label.clone())
            .when(!self.key.is_empty(), |s| {
                s.child(text(self.key.clone(), FAINT))
            })
    }
}

pub fn tip(
    label: impl Into<SharedString>,
    key: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let (label, key) = (label.into(), key.into());
    move |_, cx| {
        let (label, key) = (label.clone(), key.clone());
        cx.new(|_| Tooltip { label, key }).into()
    }
}

/// 1234567 as "1,234,567".
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Steps per second in a few characters.
pub fn rate(steps: f64) -> String {
    match steps {
        s if s >= 1e6 => format!("{:.0} M/s", s / 1e6),
        s if s >= 1e4 => format!("{:.0} k/s", s / 1e3),
        s => format!("{s:.0}/s"),
    }
}

#[cfg(test)]
mod tests {
    use super::count;

    #[test]
    fn counts_are_grouped() {
        for (n, text) in [
            (0, "0"),
            (999, "999"),
            (1000, "1,000"),
            (2_000_000, "2,000,000"),
        ] {
            assert_eq!(count(n), text);
        }
    }
}
