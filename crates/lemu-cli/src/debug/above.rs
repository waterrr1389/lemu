//! All futures at once, drawn side by side.

use super::session::Subject;
use crate::{load::Target, number::grouped};
use std::fmt::Write as _;

/// Columns for the longest future.
const WIDTH: u64 = 48;

/// One future: where it left another one, where it is looked at, and its end.
struct Line<'a> {
    name: &'a str,
    /// Index of the other one, and the position.
    parent: Option<(usize, u64)>,
    at: u64,
    end: u64,
}

/// Draws the machines of a debugger, each below the one whose past it shares.
pub fn draw<C: Target>(subjects: &[Subject<C>], current: usize) -> String {
    let lines: Vec<_> = subjects
        .iter()
        .map(|subject| Line {
            name: &subject.name,
            parent: subject.parent.as_ref().and_then(|(name, position)| {
                let index = subjects.iter().position(|other| other.name == *name)?;
                Some((index, *position))
            }),
            at: subject.timeline.position(),
            end: subject.timeline.end(),
        })
        .collect();
    let mut text = String::from("Seen from above, every moment is there at once.\n\n");
    let widest = lines.iter().map(|line| line.name.chars().count()).max();
    let longest = lines.iter().map(|line| line.end).max().unwrap_or(0).max(1);
    let column = |position: u64| {
        let at = u128::from(position) * u128::from(WIDTH) / u128::from(longest);
        at as usize
    };
    for index in order(&lines) {
        let line = &lines[index];
        let from = line.parent.map_or(0, |(_, position)| column(position));
        let bar: String = (0..=column(line.end))
            .map(|at| match at {
                // Perhaps in the past that it shares.
                _ if at == column(line.at) => '●',
                _ if at < from => ' ',
                _ if at == from && line.parent.is_some() => '└',
                _ => '─',
            })
            .collect();
        let _ = writeln!(
            text,
            "{} {:<name$}  {bar:<bars$}  {}",
            if index == current { '*' } else { ' ' },
            line.name,
            grouped(line.end),
            name = widest.unwrap_or(0),
            bars = WIDTH as usize + 1,
        );
    }
    text
}

/// Every line once, after the one it left.
fn order(lines: &[Line]) -> Vec<usize> {
    let mut order = vec![];
    let mut open: Vec<_> = (0..lines.len())
        .filter(|&index| lines[index].parent.is_none())
        .rev()
        .collect();
    while let Some(index) = open.pop() {
        order.push(index);
        let children = (0..lines.len()).rev();
        open.extend(children.filter(|&child| {
            let parent = lines[child].parent;
            parent.is_some_and(|(parent, _)| parent == index)
        }));
    }
    order
}
